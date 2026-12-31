//! The facade's shadow DOM: shadow roots, slots, adopted style sheets and custom element state,
//! which `Dom`'s methods of the same names delegate to.

use super::*;

impl DomFacade<'_> {
    #[cfg(feature = "shadow-dom")]
    pub(super) fn attach_shadow(
        &mut self,
        host: NodeHandle,
        open: bool,
    ) -> Result<NodeHandle, DomError> {
        use blitz_dom::shadow::{ShadowError, ShadowRootMode};
        if self.node(host).is_none() {
            return Err(DomError::NotFound);
        }
        let id = id_of(host);
        // The root is a node and carries its out-of-line state: charged like a created node.
        self.room_for_nodes(1, cost::detached_unit() + cost::SHADOW_ROOT_UNIT)?;
        let before = self.doc.get_node(id).map_or(0, cost::detached_cost);
        let mode = if open {
            ShadowRootMode::Open
        } else {
            ShadowRootMode::Closed
        };
        let attached = self.doc.mutate().attach_shadow(id, mode);
        let root = match attached {
            Ok(root) => root,
            Err(ShadowError::TooManySheets) => return Err(self.exhausted()),
            Err(_) => return Err(DomError::Hierarchy),
        };
        self.st.note_slot(root);
        // The host's out-of-line state and the root, in the tree of the host: counted as
        // detached with it, or as fresh once it is connected.
        let after = self.doc.get_node(id).map_or(0, cost::detached_cost);
        let added =
            after.saturating_sub(before) + self.doc.get_node(root).map_or(0, cost::detached_cost);
        if self.connected(id) {
            self.st.fresh += added;
        } else {
            self.st.detached += added;
        }
        self.st.touch();
        self.sync();
        Ok(handle(root))
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn shadow_root(&self, host: NodeHandle) -> Option<NodeHandle> {
        self.node(host)?;
        self.doc.shadow_root_of(id_of(host)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn shadow_host(&self, root: NodeHandle) -> Option<NodeHandle> {
        self.node(root)?;
        self.doc.shadow_host_of(id_of(root)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn composed_parent(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        self.node(node)?;
        self.doc.flush_shadow_state();
        self.doc.composed_parent(id_of(node)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn assigned_nodes(&mut self, slot: NodeHandle, flatten: bool) -> Vec<NodeHandle> {
        if self.node(slot).is_none() {
            return Vec::new();
        }
        self.doc.flush_shadow_state();
        let nodes = self.doc.assigned_nodes(id_of(slot), flatten);
        nodes.into_iter().map(handle).collect()
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn assigned_slot(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        self.node(node)?;
        self.doc.flush_shadow_state();
        self.doc.assigned_slot(id_of(node)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn take_slot_changes(&mut self) -> Vec<NodeHandle> {
        self.doc.flush_shadow_state();
        let slots = self.doc.take_slot_changes();
        slots
            .into_iter()
            .filter(|&s| self.doc.get_node(s).is_some())
            .map(handle)
            .collect()
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn sheet_new(&mut self) -> Result<SheetHandle, DomError> {
        self.st.reconcile_sheets(self.doc);
        self.room_for(cost::sheet_cost(b""))?;
        let created = self.doc.mutate().create_sheet();
        let id = created.map_err(|_| self.exhausted())?;
        let handle = self.st.next_sheet;
        self.st.next_sheet += 1;
        let charge = cost::sheet_cost(b"");
        self.st.sheets.push(SheetEntry {
            handle,
            id,
            charge,
            released: false,
        });
        self.st.sheet_bytes += charge;
        self.sync();
        Ok(SheetHandle::from_raw(handle))
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn sheet_replace(&mut self, sheet: SheetHandle, css: &str) -> Result<(), DomError> {
        self.check_len(css)?;
        let Some(at) = self.sheet_at(sheet) else {
            return Err(DomError::NotFound);
        };
        let (id, old) = (self.st.sheets[at].id, self.st.sheets[at].charge);
        let selectors = cost::count_selectors(css.as_bytes());
        let new = cost::sheet_cost(css.as_bytes());
        // Every distinct list holding the sheet rebuilds its cascade data with the new rules.
        self.doc.flush_shadow_styles();
        self.sync_shadow_styles();
        let (uses, before) = self.doc.shadow_cascade_uses_of_sheet(id);
        let rebuilt = uses * cost::CASCADE_SELECTOR * selectors.saturating_sub(before);
        if new + rebuilt > old {
            self.room_for(new + rebuilt - old)?;
        }
        self.doc
            .mutate()
            .replace_sheet(id, css)
            .map_err(|_| DomError::NotFound)?;
        self.st.sheets[at].charge = new;
        self.st.sheet_bytes = (self.st.sheet_bytes + new).saturating_sub(old);
        self.st.touch();
        self.sync();
        Ok(())
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn sheet_rules(&mut self, sheet: SheetHandle) -> Result<Vec<String>, DomError> {
        let at = self.sheet_at(sheet).ok_or(DomError::NotFound)?;
        self.doc
            .sheet_rule_texts(self.st.sheets[at].id)
            .ok_or(DomError::NotFound)
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn sheet_release(&mut self, sheet: SheetHandle) {
        let Some(at) = self.sheet_at(sheet) else {
            return;
        };
        self.st.invalidate_style();
        self.doc.mutate().release_sheet(self.st.sheets[at].id);
        self.st.sheets[at].released = true;
        self.st.reconcile_sheets(self.doc);
        self.sync();
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn adopt_sheets(
        &mut self,
        scope: NodeHandle,
        sheets: &[SheetHandle],
    ) -> Result<(), DomError> {
        use blitz_dom::shadow::SheetScope;
        let Some(n) = self.node(scope) else {
            return Err(DomError::NotFound);
        };
        let scope = match (&n.data, n.is_shadow_root()) {
            (NodeData::Document(_), _) => SheetScope::Document,
            (_, true) => SheetScope::ShadowRoot(id_of(scope)),
            _ => return Err(DomError::Hierarchy),
        };
        if sheets.len() > blitz_dom::shadow::MAX_ADOPTED_SHEETS {
            return Err(self.exhausted());
        }
        let mut ids = Vec::with_capacity(sheets.len());
        for &s in sheets {
            let at = self.sheet_at(s).ok_or(DomError::NotFound)?;
            if self.st.sheets[at].released {
                return Err(DomError::NotFound);
            }
            ids.push(self.st.sheets[at].id);
        }
        // A list no root built yet gets cascade data of its own: charged, and refused past the
        // room (the engine's count is exact once pending lists are built).
        if let SheetScope::ShadowRoot(root) = scope {
            self.doc.flush_shadow_styles();
            self.sync_shadow_styles();
            let selectors = self.doc.shadow_cascade_cost_of_adoption(root, &ids);
            if selectors > 0 {
                self.room_for(cost::cascade_cost(1, selectors))?;
            }
        }
        self.doc
            .mutate()
            .set_adopted_sheets(scope, &ids)
            .map_err(|_| DomError::NotFound)?;
        // Sheets the old list held alone may be gone now.
        self.st.reconcile_sheets(self.doc);
        self.st.touch();
        self.sync();
        Ok(())
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn set_defined(&mut self, node: NodeHandle, defined: bool) {
        if self.element(node).is_some() {
            self.doc.mutate().set_defined(id_of(node), defined);
            self.st.touch();
        }
    }

    #[cfg(feature = "shadow-dom")]
    pub(super) fn set_custom_state(&mut self, node: NodeHandle, name: &str, on: bool) {
        if self.element(node).is_none() || name.is_empty() || self.check_len(name).is_err() {
            return;
        }
        let id = id_of(node);
        let had = self.doc.has_custom_state(id, name);
        if had == on {
            return;
        }
        // The state's atom and its slot in the list, as written bytes.
        let weight = name.len() + 8;
        let charged = if on {
            self.charge_written(id, 0, weight)
        } else {
            self.charge_written(id, weight, 0)
        };
        if charged.is_err() {
            return;
        }
        self.doc.mutate().set_custom_state(id, name, on);
        self.st.touch();
    }
}

#[cfg(feature = "shadow-dom")]
impl DomFacade<'_> {
    /// Read the engine's shadow style charge, and bound the cascade data it may build at its
    /// next flush (a `<style>` with new text in a shadow tree, a list no root built yet) to
    /// what the room leaves: past it the engine leaves a root's sheets out.
    pub(super) fn sync_shadow_styles(&mut self) {
        let st = &mut *self.st;
        st.shadow_styles = cost::shadow_styles_cost(self.doc);
        let stats = self.doc.shadow_cascade_stats();
        let limit = (st.room != usize::MAX).then(|| {
            let free = (st.room()).saturating_sub(st.charge() + st.claim(st.meter.used()));
            stats.selectors + free / cost::CASCADE_SELECTOR
        });
        self.doc.set_shadow_cascade_limit(limit);
        if stats.refused > st.cascade_refused {
            st.cascade_refused = stats.refused;
            let _ = self.refuse(
                Refusal::Styles,
                format!(
                    "shadow styles past the room: {} sheet lists left out",
                    stats.refused
                ),
            );
        }
    }

    /// The entry of a sheet handle the host still holds.
    fn sheet_at(&self, sheet: SheetHandle) -> Option<usize> {
        self.st.sheets.iter().position(|s| s.handle == sheet.raw())
    }
}
