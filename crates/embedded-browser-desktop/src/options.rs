//! Command-line flags and the desktop's defaults (docs/desktop.md, "Config").

use std::path::PathBuf;

use embedded_browser::{Config, Limits};

#[path = "../../../boards/shared-real/p4_budget.rs"]
mod p4_budget;

pub const USAGE: &str = "\
usage: eb-desktop [url-or-file] [flags]

  --size WxH             window size in logical pixels (default 1280x800)
  --page-heap MB         the page budget, the engine's estimate of a page's heap (default 96)
  --js-heap MB           the JS heap of a page that runs scripts (default 32)
  --strip-margin PX      rows cached above and below the window for scrolling (default half
                         the window height)
  --rgb565               16-bit colour: half the scroll cache, dithered
  --scale N              draw each pixel N x N (HiDPI; default: the screen's scale factor
                         rounded down, 1 below 2)
  --cache-dir DIR        the data folder: the disk store, its secret, a lock (default: the
                         user's cache folder)
  --cache-size MB        its cap (default 512)
  --no-cache             no disk store: no HTTP cache, cookies and storage in RAM only
  --no-js                do not run page scripts
  --user-agent TEXT      the User-Agent header and navigator.userAgent
  --search URL           the search for text typed in the address bar: the URL the query is
                         appended to (default https://lite.duckduckgo.com/lite/?q=)
  --screenshot FILE      load the page, write the window to FILE (PNG) and exit: 0 when the
                         page loaded, 1 when it failed (a smoke test)
  --wait MS              with --screenshot: keep running this long after the load (default 1000)
  --timeout S            with --screenshot: give up loading after S seconds (default 60)
  --image-report         with --screenshot: what became of the page's images, by cause,
                         their bytes and the heap's peak (use with --no-cache)
  --p4                   the P4 board's limits and page budget (boards/shared-real/p4_budget.rs),
                         to see what it would show; use with --size 1024x640 (a 1024x600 page)
";

/// What the flags asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub url: Option<String>,
    pub size: (u32, u32),
    pub page_heap_mb: usize,
    pub js_heap_mb: usize,
    pub strip_margin: Option<u16>,
    pub rgb565: bool,
    pub scale: Option<u32>,
    pub cache_dir: Option<PathBuf>,
    pub cache_mb: u64,
    pub no_cache: bool,
    pub no_js: bool,
    pub user_agent: Option<String>,
    pub search: Option<String>,
    pub screenshot: Option<PathBuf>,
    pub wait_ms: u64,
    pub timeout_s: u64,
    pub image_report: bool,
    pub p4: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            url: None,
            size: (1280, 800),
            page_heap_mb: 96,
            js_heap_mb: 32,
            strip_margin: None,
            rgb565: false,
            scale: None,
            cache_dir: None,
            cache_mb: 512,
            no_cache: false,
            no_js: false,
            user_agent: None,
            search: None,
            screenshot: None,
            wait_ms: 1000,
            timeout_s: 60,
            image_report: false,
            p4: false,
        }
    }
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut o = Self::default();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{arg} needs a value"))
            };
            match arg.as_str() {
                "--size" => {
                    let v = value()?;
                    o.size = v
                        .split_once('x')
                        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                        .filter(|&(w, h): &(u32, u32)| w >= 200 && h >= 100)
                        .ok_or_else(|| format!("bad --size {v}"))?;
                }
                "--page-heap" => o.page_heap_mb = number(arg, &value()?)?,
                "--js-heap" => o.js_heap_mb = number(arg, &value()?)?,
                "--strip-margin" => o.strip_margin = Some(number(arg, &value()?)?),
                "--rgb565" => o.rgb565 = true,
                "--scale" => o.scale = Some(number::<u32>(arg, &value()?)?.clamp(1, 4)),
                "--cache-dir" => o.cache_dir = Some(value()?.into()),
                "--cache-size" => o.cache_mb = number(arg, &value()?)?,
                "--no-cache" => o.no_cache = true,
                "--no-js" => o.no_js = true,
                "--user-agent" => o.user_agent = Some(value()?),
                "--search" => o.search = Some(value()?),
                "--screenshot" => o.screenshot = Some(value()?.into()),
                "--wait" => o.wait_ms = number(arg, &value()?)?,
                "--timeout" => o.timeout_s = number(arg, &value()?)?,
                "--image-report" => o.image_report = true,
                "--p4" => o.p4 = true,
                "-h" | "--help" => return Err(String::new()),
                flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}")),
                url if o.url.is_none() => o.url = Some(url.to_owned()),
                extra => return Err(format!("unexpected argument {extra}")),
            }
        }
        Ok(o)
    }

    /// The page browser's config for a page area of `width` x `height`.
    pub fn config(&self, width: u16, height: u16) -> Config {
        const MB: usize = 1 << 20;
        let mut config = Config {
            width,
            height,
            strip_margin: self.strip_margin.unwrap_or(height / 2),
            // A physical keyboard.
            keyboard: false,
            limits: Limits {
                document_bytes: 16 * MB,
                subresource_bytes: 4 * MB,
                image_bytes: 8 * MB,
                image_pixels: 16 << 20,
                subresources: 512,
                dom_nodes: 200_000,
                page_heap: self.page_heap_mb * MB,
                js_heap: self.js_heap_mb * MB,
                script_bytes: 4 * MB,
                ..Limits::default()
            },
            ..Config::default()
        };
        if self.p4 {
            // As boards/p4-function-ev-real configures the core.
            config.strip_margin = p4_budget::STRIP_MARGIN;
            config.limits = p4_budget::limits();
        }
        if let Some(ua) = &self.user_agent {
            config.user_agent.clone_from(ua);
        }
        // Date and Intl keep the computer's zone (UTC when it has no IANA name).
        #[cfg(feature = "js")]
        if let Ok(zone) = iana_time_zone::get_timezone() {
            config.time_zone = zone;
        }
        config
    }

    /// The browser's data folder (the store, its secret, the lock): `--cache-dir`, else the
    /// platform's per-user cache folder.
    pub fn data_dir(&self) -> Option<PathBuf> {
        self.cache_dir.clone().or_else(crate::data_dir::base_dir)
    }
}

fn number<T: std::str::FromStr>(flag: &str, v: &str) -> Result<T, String> {
    v.parse().map_err(|_| format!("bad {flag} {v}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn flags_parse() {
        let o = parse(&[
            "example.com",
            "--size",
            "800x600",
            "--page-heap",
            "32",
            "--rgb565",
            "--no-js",
        ])
        .unwrap();
        assert_eq!(o.url.as_deref(), Some("example.com"));
        assert_eq!(o.size, (800, 600));
        assert_eq!(o.page_heap_mb, 32);
        assert!(o.rgb565 && o.no_js);
        assert_eq!(parse(&[]).unwrap(), Options::default());
        let o = parse(&["--search", "https://example.com/s?q="]).unwrap();
        assert_eq!(o.search.as_deref(), Some("https://example.com/s?q="));
        assert!(parse(&["--size", "10x10"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["a", "b"]).is_err());
        assert!(parse(&["--page-heap"]).is_err());
    }

    #[test]
    fn the_config_is_sized_for_a_desktop() {
        let c = Options::default().config(1280, 760);
        assert_eq!(c.strip_margin, 380);
        assert!(!c.keyboard);
        assert_eq!(c.limits.page_heap, 96 << 20);
        assert_eq!(c.user_agent, embedded_browser::DEFAULT_USER_AGENT);
    }
}
