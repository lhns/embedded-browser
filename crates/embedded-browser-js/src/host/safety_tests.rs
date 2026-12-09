//! Network safety through the real `Browser` (docs/api.md): a public page reaches no private
//! address and no `file:` URL by any path, private and `file:` pages keep reaching their
//! devices, and the host's requests are bounded.

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, LogLine, NoStore, TouchEvent, is_private_url};

use super::{HostOptions, QuickJsHost};

type B = Browser<FixtureNet, NoStore, QuickJsHost>;

const HTML: &[(&str, &str)] = &[("content-type", "text/html")];
const PUBLIC: &str = "http://pub.example/";
const PLUG: &str = "http://192.168.1.50/cm?cmnd=Power%20Toggle";

struct P {
    b: B,
    log: Rc<RefCell<Vec<LogLine>>>,
}

impl P {
    fn open(url: &str, html: &str, routes: impl FnOnce(&mut FixtureNet)) -> Self {
        let mut net = FixtureNet::new();
        net.page(url, 200, HTML, html.as_bytes());
        routes(&mut net);
        let mut b = Browser::new(Config::default(), net)
            .with_scripts(QuickJsHost::new(HostOptions::default()));
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        b.set_logger(move |line| l.borrow_mut().push(line));
        b.set_clock(0.0);
        b.load(url);
        let mut p = Self { b, log };
        p.settle();
        p
    }

    fn settle(&mut self) {
        for _ in 0..60 {
            self.b.tick();
        }
    }

    fn urls(&self) -> Vec<String> {
        self.b
            .net()
            .requests
            .iter()
            .map(|r| r.url.clone())
            .collect()
    }

    fn lines(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|l| l.message.clone())
            .collect()
    }
}

#[test]
fn a_public_page_reaches_no_private_address() {
    let html = format!(
        "<link rel=stylesheet href=\"http://192.168.1.50/a.css\">\
         <style>@font-face{{font-family:f;src:url(http://192.168.1.50/font)}} \
         p{{font-family:f;background:url(http://printer.local/b)}}</style>\
         <p>x</p><img src=\"{PLUG}\"><img srcset=\"http://192.168.1.50/ss 2x\">\
         <div style=\"background:url(http://[::1]/bg)\">x</div>\
         <iframe src=\"http://192.168.1.50/f\"></iframe>\
         <img src=\"http://pub.example/i.png\">\
         <script src=\"http://10.0.0.2/x.js\"></script>\
         <script>var i=document.createElement('img'); i.src='http://192.168.1.51/x';\
         document.body.appendChild(i); var k=document.createElement('link'); k.rel='stylesheet';\
         k.href='http://192.168.1.53/c.css'; document.head.appendChild(k);\
         document.body.innerHTML+='<img src=\"http://192.168.1.54/z\">';\
         fetch('http://192.168.1.55/').catch(function(){{}});</script>"
    );
    let p = P::open(PUBLIC, &html, |n| {
        n.page(
            "http://pub.example/i.png",
            302,
            &[("location", "http://127.0.0.1/cm")],
            b"",
        );
    });
    let urls = p.urls();
    assert!(urls.iter().all(|u| !is_private_url(u)), "{urls:?}");
    // The page and its public image went out, the latter with the flag set.
    assert!(
        urls.iter().any(|u| u == "http://pub.example/i.png"),
        "{urls:?}"
    );
    assert!(p.b.net().requests[1..].iter().all(|r| r.block_private));
}

#[test]
fn a_public_page_reaches_no_file_url() {
    let p = P::open(
        PUBLIC,
        "<link rel=stylesheet href=\"file:///sd/secret.css\"><p>x</p>\
         <img src=\"file:///sd/a.png\"><script src=\"file:///sd/conf.js\"></script>",
        |n| {
            n.page("file:///sd/conf.js", 200, &[], b"console.log('leak')");
        },
    );
    assert_eq!(p.urls(), [PUBLIC]);
    assert!(!p.lines().iter().any(|l| l.contains("leak")));
}

#[test]
fn a_public_page_script_navigates_to_no_private_or_file_url() {
    for target in [PLUG, "file:///sd/a.html"] {
        let p = P::open(
            PUBLIC,
            &format!("<script>location.href='{target}'</script>"),
            |n| {
                n.page(target, 200, HTML, b"<p>reached</p>");
            },
        );
        assert_eq!(p.urls(), [PUBLIC], "{target}");
        assert!(p.b.element_by_id("reached").is_none());
    }
}

#[test]
fn private_and_file_pages_reach_private_devices() {
    let page = "<img src=\"http://192.168.1.50/i.png\"><script src=\"http://10.0.0.2/x.js\">\
                </script><script>fetch('/state').then(function(){console.log('state')})</script>";
    let p = P::open("http://hub.local/", page, |n| {
        n.page("http://10.0.0.2/x.js", 200, &[], b"console.log('x')")
            .page("http://hub.local/state", 200, &[], b"{}");
    });
    let urls = p.urls();
    assert!(
        urls.iter().any(|u| u == "http://192.168.1.50/i.png"),
        "{urls:?}"
    );
    let lines = p.lines();
    assert!(
        lines.iter().any(|l| l == "x") && lines.iter().any(|l| l == "state"),
        "{lines:?}"
    );

    assert!(p.b.net().requests.iter().all(|r| !r.block_private));

    let p = P::open(
        "file:///sd/a.html",
        "<img src=\"http://192.168.1.50/i.png\"><script src=\"b.js\"></script>",
        |n| {
            n.page(
                "file:///sd/b.js",
                200,
                &[],
                b"location.href='http://192.168.1.50/x'",
            );
            n.page("http://192.168.1.50/x", 200, HTML, b"<p id=dev>dev</p>");
        },
    );
    let urls = p.urls();
    assert!(urls.iter().any(|u| u == "file:///sd/b.js"), "{urls:?}");
    assert!(p.b.element_by_id("dev").is_some(), "{urls:?}");
}

#[test]
fn the_user_may_follow_a_link_from_a_public_page_to_a_device() {
    let mut p = P::open(
        PUBLIC,
        &format!("<a href=\"{PLUG}\" style=\"display:block;width:200px;height:100px\">plug</a>"),
        |n| {
            n.page(PLUG, 200, HTML, b"<p id=on>on</p>");
        },
    );
    let at = Point::new(50, 50);
    p.b.touch(TouchEvent::Down(at));
    p.b.touch(TouchEvent::Up(at));
    p.settle();
    assert!(p.b.element_by_id("on").is_some(), "{:?}", p.urls());
}

#[test]
fn host_requests_and_bodies_are_bounded() {
    let p = P::open(
        PUBLIC,
        "<script>var b=new Uint8Array(400000); fetch('/hang',{method:'POST',body:b})\
         .catch(function(e){console.log('big '+e.name)});\
         var n=0; for(var i=0;i<300;i++){fetch('/hang').catch(function(){n++})}\
         setTimeout(function(){console.log('refused '+n)},0)</script>",
        |n| {
            n.hang("http://pub.example/hang");
        },
    );
    let sent = p.urls().iter().filter(|u| u.ends_with("/hang")).count();
    assert_eq!(sent, 16, "{:?}", p.lines());
    assert!(p.b.net().requests.iter().all(|r| r.body.is_empty()));
    let lines = p.lines();
    assert!(lines.iter().any(|l| l == "big TypeError"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "refused 284"), "{lines:?}");
}

#[test]
fn forbidden_headers_are_dropped() {
    let p = P::open(
        PUBLIC,
        "<script>fetch('/h',{headers:{'Transfer-Encoding':'chunked','Upgrade':'websocket',\
         'Referer':'http://x/','User-Agent':'evil','Sec-Fetch-Site':'none','Proxy-X':'1',\
         'Content-Length':'9','X-Ok':'1'}})</script>",
        |n| {
            n.page("http://pub.example/h", 200, &[], b"");
        },
    );
    let r = p.b.net().requests.iter().find(|r| r.url.ends_with("/h"));
    let names: Vec<&str> = r.unwrap().headers.iter().map(|(k, _)| k.as_str()).collect();
    // The script's `User-Agent` is dropped; the core's own goes out, with its `Accept`.
    assert_eq!(names, ["x-ok", "Accept-Encoding", "User-Agent", "Accept"]);
    let ua = r.unwrap().headers.iter().find(|(k, _)| k == "User-Agent");
    assert_eq!(ua.unwrap().1, embedded_browser::DEFAULT_USER_AGENT);
}

#[test]
fn a_dispatched_click_on_a_link_navigates_nowhere() {
    let mut p = P::open(
        PUBLIC,
        &format!(
            "<a id=a href=\"{PLUG}\">x</a><form id=f action=\"{PLUG}\"><button id=b>go</button>\
             </form><script>document.getElementById('a').dispatchEvent(new MouseEvent('click',\
             {{bubbles:true}})); document.getElementById('b').dispatchEvent(new MouseEvent(\
             'click',{{bubbles:true}}))</script><p id=z style=\"height:100px\">z</p>"
        ),
        |n| {
            n.page(PLUG, 200, HTML, b"<p>on</p>");
        },
    );
    // A later tap elsewhere must not run a navigation the script queued.
    let at = Point::new(300, 400);
    p.b.touch(TouchEvent::Down(at));
    p.b.touch(TouchEvent::Up(at));
    p.settle();
    assert_eq!(p.urls(), [PUBLIC], "{:?}", p.lines());
}
