//! The fork's code memory census (docs/js/flash-code.md, chunk 0): what QuickJS holds for
//! compiled code, by category. For measurement tools only; off unless `js-code-census`.

use rquickjs::qjs;

/// `JSCodeCensus` in the fork's quickjs.h. Sizes are the C build's struct sizes; `*_chars` are
/// characters plus the terminator.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodeCensus {
    pub header_size: i64,
    pub vardef_size: i64,
    pub closure_var_size: i64,
    pub atom_header_size: i64,
    /// Function headers (`JSFunctionBytecode`), and those with code in RAM.
    pub func_count: i64,
    pub func_loaded: i64,
    pub closure_var_count: i64,
    /// Variable definitions of loaded bodies.
    pub vardef_count: i64,
    pub cpool_slots: i64,
    /// Strings in constant pools that are not atoms, in the pool and in its template objects
    /// (shared ones counted by fraction).
    pub cpool_str_count: i64,
    pub cpool_str_bytes: i64,
    /// Template objects (a tagged template's strings array and its `raw` array) and their bytes;
    /// their strings are in `cpool_str_*`.
    pub cpool_tmpl_count: i64,
    pub cpool_tmpl_bytes: i64,
    pub code_bytes: i64,
    pub pc2line_bytes: i64,
    pub source_bytes: i64,
    /// Lazy bodies in RAM now, and their high-water mark since the runtime started.
    pub body_bytes: i64,
    pub body_peak: i64,
    pub blob_count: i64,
    pub blob_atom_entries: i64,
    pub blob_table_bytes: i64,
    /// The atom array and hash table.
    pub atom_table_bytes: i64,
    pub atom_builtin_count: i64,
    pub atom_builtin_chars: i64,
    /// Atoms that function headers, loaded code or a lazy blob's atom table refer to.
    pub atom_code_count: i64,
    pub atom_code_chars: i64,
    pub atom_other_count: i64,
    pub atom_other_chars: i64,
    pub marks_failed: i64,
}

unsafe extern "C" {
    fn JS_ComputeCodeCensus(rt: *mut qjs::JSRuntime, c: *mut CodeCensus);
    fn JS_CodeBodyBytesPtr(rt: *mut qjs::JSRuntime) -> *const i64;
    fn JS_StringCensusDump(rt: *mut qjs::JSRuntime, path: *const std::ffi::c_char) -> i32;
    fn JS_StringCensusSeq() -> u32;
    fn JS_ObjectCensusDump(rt: *mut qjs::JSRuntime, path: *const std::ffi::c_char) -> i32;
}

/// Writes every live GC object with its class, shape and origin to `path` (measurement-only
/// fork patch, docs/js/runtime-objects.md).
pub(crate) fn object_dump(rt: *mut qjs::JSRuntime, path: &str) -> i32 {
    let c = std::ffi::CString::new(path).expect("path");
    // SAFETY: a live runtime and a NUL-terminated path.
    unsafe { JS_ObjectCensusDump(rt, c.as_ptr()) }
}

/// Writes every live string and rope with its origin to `path` (measurement-only fork patch).
pub(crate) fn string_dump(rt: *mut qjs::JSRuntime, path: &str) -> i32 {
    let c = std::ffi::CString::new(path).expect("path");
    // SAFETY: a live runtime and a NUL-terminated path.
    unsafe { JS_StringCensusDump(rt, c.as_ptr()) }
}

/// The census's allocation sequence number.
pub fn string_seq() -> u32 {
    // SAFETY: reads a counter.
    unsafe { JS_StringCensusSeq() }
}

/// Where the runtime counts its resident lazy body bytes (the next `i64` is the high-water
/// mark). Valid while the runtime lives.
pub(crate) fn body_bytes_ptr(rt: *mut qjs::JSRuntime) -> *const i64 {
    // SAFETY: a live runtime.
    unsafe { JS_CodeBodyBytesPtr(rt) }
}

pub(crate) fn compute(rt: *mut qjs::JSRuntime) -> CodeCensus {
    let mut c = CodeCensus::default();
    // SAFETY: a live runtime; the struct matches JSCodeCensus (int64_t fields only).
    unsafe { JS_ComputeCodeCensus(rt, &mut c) };
    c
}

impl CodeCensus {
    /// `key=value` pairs on one line, bytes as plain integers.
    pub fn line(&self) -> String {
        let h = self.func_count * self.header_size;
        let hdr = |n: i64| n * self.atom_header_size;
        format!(
            "func_count={} func_loaded={} header_size={} header_bytes={h} closure_vars={}              closure_var_bytes={} vardefs={} vardef_bytes={} cpool_slots={} cpool_bytes={}              cpool_strs={} cpool_str_bytes={} cpool_templates={} cpool_template_bytes={} code_bytes={} pc2line_bytes={} source_bytes={}              body_bytes={} body_peak={} blobs={} blob_atom_entries={} blob_table_bytes={}              atom_table_bytes={} atoms_builtin={} atoms_builtin_bytes={} atoms_code={}              atoms_code_header_bytes={} atoms_code_char_bytes={} atoms_other={}              atoms_other_header_bytes={} atoms_other_char_bytes={} marks_failed={}",
            self.func_count,
            self.func_loaded,
            self.header_size,
            self.closure_var_count,
            self.closure_var_count * self.closure_var_size,
            self.vardef_count,
            self.vardef_count * self.vardef_size,
            self.cpool_slots,
            self.cpool_slots * std::mem::size_of::<qjs::JSValue>() as i64,
            self.cpool_str_count,
            self.cpool_str_bytes,
            self.cpool_tmpl_count,
            self.cpool_tmpl_bytes,
            self.code_bytes,
            self.pc2line_bytes,
            self.source_bytes,
            self.body_bytes,
            self.body_peak,
            self.blob_count,
            self.blob_atom_entries,
            self.blob_table_bytes,
            self.atom_table_bytes,
            self.atom_builtin_count,
            hdr(self.atom_builtin_count) + self.atom_builtin_chars,
            self.atom_code_count,
            hdr(self.atom_code_count),
            self.atom_code_chars,
            self.atom_other_count,
            hdr(self.atom_other_count),
            self.atom_other_chars,
            self.marks_failed,
        )
    }
}
