use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::blob::{BlobStore, Class};
use crate::folder_store::FolderStore;
use crate::tiered_store::TieredStore;

fn size(i: usize) -> usize {
    match i % 10 { 0 => 200 << 10, 1..=3 => 24 << 10, _ => 3 << 10 }
}

type Op = Box<dyn FnMut(usize, &[u8], bool)>;

fn split_write(p: &Path, d: &[u8], sync: bool) {
    let mut f = File::create(p).unwrap();
    f.write_all(&[1]).unwrap();
    f.write_all(d).unwrap();
    if sync { f.sync_all().unwrap(); }
}

/// The write patterns of section 1, interleaved; `set` 1, 2 or 3 picks the table.
pub fn run(set: u8) {
    // args: DIR N
    let root = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| std::env::temp_dir().to_string_lossy().into()))
        .join(format!("eb-wb-{}", std::process::id()));
    let n: usize = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(1000);
    let rounds: usize = 10;
    let data: Vec<u8> = (0..(200 << 10)).map(|i| (i * 31 % 251) as u8).collect();
    let mk = |name: &str| { let d = root.join(name); fs::create_dir_all(&d).unwrap(); d };

    let mut variants: Vec<(&str, Op)> = Vec::new();
    static mut STEPS: [[f64; 5]; 2] = [[0.0; 5]; 2];
    if set == 1 {
        // section 1's first table: plain patterns, FolderStore, TieredStore, sync_all
        { let d = mk("a"); variants.push(("A fs::write new", Box::new(move |i, v, _| fs::write(d.join(format!("k.{i:06}")), v).unwrap()))); }
        { let d = mk("b"); variants.push(("B write tmp, rename to new", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); fs::write(&t, v).unwrap(); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
        { let d = mk("c"); variants.push(("C write tmp, rename over existing", Box::new(move |i, v, pre| { let p = d.join(format!("k.{i:06}")); if pre { fs::write(&p, b"old").unwrap(); return; } let t = d.join(format!("~k.{i:06}")); fs::write(&t, v).unwrap(); fs::rename(t, p).unwrap(); }))); }
        { let d = mk("d"); variants.push(("D 2 writes tmp (lead 0x01), rename to new", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); split_write(&t, v, false); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
        { let d = mk("g"); variants.push(("G write tmp + sync_all, rename", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); let mut f = File::create(&t).unwrap(); f.write_all(v).unwrap(); f.sync_all().unwrap(); drop(f); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
        { let d = mk("fs"); let mut s = FolderStore::new(&d, 64 << 30).with_max_entries(n + 10); variants.push(("H FolderStore::put Cache", Box::new(move |i, v, _| { assert!(s.put(&format!("k.{i:06}"), v, Class::Cache).stored()); }))); }
        { let d = mk("ts"); let mut s = TieredStore::new(vec![Box::new(FolderStore::new(&d, 64 << 30).with_max_entries(n + 10))]); variants.push(("J TieredStore[Folder]::put Cache", Box::new(move |i, v, _| { assert!(s.put(&format!("k.{i:06}"), v, Class::Cache).stored()); }))); }
        { let d = mk("onew"); variants.push(("K lead byte joined, one write, rename", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); let mut b = Vec::with_capacity(v.len() + 1); b.push(1); b.extend_from_slice(v); fs::write(&t, &b).unwrap(); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
    }
    if set == 2 {
        // lead bytes and classes
        fn lead(d: &Path, i: usize, v: &[u8], b: u8) { let t = d.join(format!("~k.{i:06}")); let mut f = File::create(&t).unwrap(); f.write_all(&[b]).unwrap(); f.write_all(v).unwrap(); drop(f); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }
        for b in [0u8, 1, 2, 3, 0x45] { let d = mk(&format!("lead{b}")); let name: &'static str = Box::leak(format!("D lead byte {b:#04x}, 2 writes, rename").into_boxed_str()); variants.push((name, Box::new(move |i, v, _| lead(&d, i, v, b)))); }
        for (c, cn) in [(Class::Cache, "Cache"), (Class::Code, "Code"), (Class::Data, "Data")] { let d = mk(cn); let mut s = FolderStore::new(&d, 64 << 30).with_max_entries(n + 10); let name: &'static str = Box::leak(format!("H FolderStore::put {cn}").into_boxed_str()); variants.push((name, Box::new(move |i, v, _| { assert!(s.put(&format!("k.{i:06}"), v, c).stored()); }))); }
        { let d = mk("ts2"); let mut s = TieredStore::new(vec![Box::new(FolderStore::new(&d, 64 << 30).with_max_entries(n + 10))]); variants.push(("J TieredStore[Folder]::put Cache", Box::new(move |i, v, _| { assert!(s.put(&format!("k.{i:06}"), v, Class::Cache).stored()); }))); }
    }
    if set == 3 {
    // steps of the 2-writes+rename pattern, lead 0x00 vs 0x01: create, write 1, write 2, close, rename
    for (si, b) in [(0usize, 0u8), (1, 1)] { let d = mk(&format!("st{b}")); let name: &'static str = Box::leak(format!("S steps lead {b:#04x}").into_boxed_str()); variants.push((name, Box::new(move |i, v, _| {
        let t = d.join(format!("~k.{i:06}")); let mut ts = [Instant::now(); 6];
        let mut f = File::create(&t).unwrap(); ts[1] = Instant::now();
        f.write_all(&[b]).unwrap(); ts[2] = Instant::now();
        f.write_all(v).unwrap(); ts[3] = Instant::now();
        drop(f); ts[4] = Instant::now();
        fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); ts[5] = Instant::now();
        for k in 0..5 { unsafe { STEPS[si][k] += (ts[k+1]-ts[k]).as_secs_f64()*1e3; } }
    }))); }
    { let d = mk("one0"); variants.push(("Q lead 0x00 in one write, rename", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); let mut x = vec![0u8]; x.extend_from_slice(v); fs::write(&t, x).unwrap(); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
    { let d = mk("two0nr"); variants.push(("R lead 0x00, 2 writes, no rename", Box::new(move |i, v, _| { let p = d.join(format!("k.{i:06}")); let mut f = File::create(&p).unwrap(); f.write_all(&[0]).unwrap(); f.write_all(v).unwrap(); }))); }
    { let d = mk("two0nz"); variants.push(("T lead 0x00 then 0x45.., 2 writes, rename", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); let mut f = File::create(&t).unwrap(); f.write_all(&[0]).unwrap(); f.write_all(b"EBT1xxxxxxxx").unwrap(); f.write_all(v).unwrap(); drop(f); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
    { let d = mk("zz"); variants.push(("U 00 00 start, one write, rename", Box::new(move |i, v, _| { let t = d.join(format!("~k.{i:06}")); let mut x = vec![0u8, 0, 0, 0]; x.extend_from_slice(&v[4.min(v.len())..]); fs::write(&t, x).unwrap(); fs::rename(t, d.join(format!("k.{i:06}"))).unwrap(); }))); }
    }
    // pre-populate for the "over existing" variants
    for (name, op) in variants.iter_mut() { if name.contains("existing") { for i in 0..n { op(i, b"", true); } } }
    let mut tot = vec![Duration::ZERO; variants.len()];
    let mut by_size = vec![[Duration::ZERO; 3]; variants.len()];
    let per = n / rounds;
    for r in 0..rounds {
        // rotate the order of variants per round, so drift in the machine's load hits all alike
        let k = variants.len();
        for j in 0..k {
            let vi = (j + r) % k;
            let op = &mut variants[vi].1;
            for i in r * per..(r + 1) * per {
                let t = Instant::now();
                op(i, &data[..size(i)], false);
                let e = t.elapsed();
                tot[vi] += e;
                by_size[vi][match size(i) { s if s == 200 << 10 => 2, s if s == 24 << 10 => 1, _ => 0 }] += e;
            }
        }
    }
    let cnt = [n as f64 * 0.6, n as f64 * 0.3, n as f64 * 0.1];
    for (vi, (name, _)) in variants.iter().enumerate() {
        let b = by_size[vi];
        println!("{name:45} {:7.2} ms/put   3K {:6.2}  24K {:6.2}  200K {:6.2}", tot[vi].as_secs_f64() * 1e3 / n as f64,
            b[0].as_secs_f64()*1e3/cnt[0], b[1].as_secs_f64()*1e3/cnt[1], b[2].as_secs_f64()*1e3/cnt[2]);
    }
    if set == 3 { unsafe { for si in 0..2 { let st = STEPS[si]; println!("steps lead {si}: create {:.2} write1 {:.2} write2 {:.2} close {:.2} rename {:.2} ms", st[0]/n as f64, st[1]/n as f64, st[2]/n as f64, st[3]/n as f64, st[4]/n as f64); } } }
    let _ = fs::remove_dir_all(&root);
}

/// Mount time: n entries written through the layer, then a new FolderStore over them.
pub fn mount(root: &Path, n: usize) {
    let d = root.join(format!("m{n}"));
    let _ = fs::remove_dir_all(&d);
    let data: Vec<u8> = (0..(200 << 10)).map(|i| (i * 31 % 251) as u8).collect();
    {
        let mut s = TieredStore::new(vec![Box::new(FolderStore::new(&d, 64 << 30).with_max_entries(n + 10))]);
        let t = Instant::now();
        for i in 0..n { s.put(&format!("{:016x}.b", i * 2654435761usize), &data[..size(i)], Class::Cache); }
        println!("{n} entries: put {:.2} ms each (TieredStore over FolderStore)", t.elapsed().as_secs_f64() * 1e3 / n as f64);
    }
    for round in 0..3 {
        let t = Instant::now();
        let s = FolderStore::new(&d, 64 << 30).with_max_entries(n + 10);
        println!("{n} entries: open (index scan) #{round} {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
        drop(s);
    }
    let mut s = TieredStore::new(vec![Box::new(FolderStore::new(&d, 64 << 30).with_max_entries(n + 10))]);
    let t = Instant::now();
    let mut k = 0; for i in (0..n).step_by(7) { if s.get(&format!("{:016x}.b", i * 2654435761usize)).is_some() { k += 1; } }
    println!("{n} entries: get {:.3} ms each ({k} hits)", t.elapsed().as_secs_f64() * 1e3 / k as f64);
    let _ = fs::remove_dir_all(&d);
}

/// Put n files with one of two patterns, then open the store three times.
/// pattern 0: FolderStore::put direct, value starting 0x00 (PR #155's bench);
/// pattern 1: TieredStore over FolderStore (the app's put: class byte, header, value).
pub fn moved(root: &Path, n: usize, pattern: u8) {
    let d = root.join(format!("mv{pattern}-{n}"));
    let _ = fs::remove_dir_all(&d);
    let data: Vec<u8> = (0..(200 << 10)).map(|i| (i * 31 % 251) as u8).collect();
    let t = Instant::now();
    if pattern == 0 {
        let mut s = FolderStore::new(&d, 64 << 30).with_max_entries(n + 10);
        for i in 0..n { s.put(&format!("bench.{i:06}"), &data[..size(i)], Class::Cache); }
    } else {
        let mut s = TieredStore::new(vec![Box::new(FolderStore::new(&d, 64 << 30).with_max_entries(n + 10))]);
        for i in 0..n { s.put(&format!("bench.{i:06}"), &data[..size(i)], Class::Cache); }
    }
    let put = t.elapsed().as_secs_f64() * 1e3 / n as f64;
    let mut opens = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        let s = FolderStore::new(&d, 64 << 30).with_max_entries(n + 10);
        opens.push(t.elapsed().as_secs_f64() * 1e3 / n as f64);
        drop(s);
    }
    println!("pattern {pattern}, {n} files: put {put:.2} ms each; open #0 {:.2} #1 {:.2} #2 {:.2} ms per file; put + first open {:.2} ms per file", opens[0], opens[1], opens[2], put + opens[0]);
    let _ = fs::remove_dir_all(&d);
}

/// After app-pattern puts: names-only listing, then first and second read of each file;
/// and a pack: 16 MB appended, then first open and reads, then 200 synced 3 KB appends.
pub fn followup(root: &Path, n: usize) {
    let d = root.join(format!("fu{n}"));
    let _ = fs::remove_dir_all(&d);
    let data: Vec<u8> = (0..(200 << 10)).map(|i| (i * 31 % 251) as u8).collect();
    {
        let mut s = TieredStore::new(vec![Box::new(FolderStore::new(&d, 64 << 30).with_max_entries(n + 10))]);
        for i in 0..n { s.put(&format!("{:016x}.b", i * 2654435761usize), &data[..size(i)], Class::Cache); }
    }
    let t = Instant::now();
    let names: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().path()).collect();
    println!("{n} files: names-only listing {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    for round in 0..2 {
        let t = Instant::now();
        for p in &names { let _ = fs::read(p).unwrap(); }
        println!("{n} files: read #{round} {:.2} ms per file", t.elapsed().as_secs_f64() * 1e3 / n as f64);
    }
    let _ = fs::remove_dir_all(&d);
    // pack
    fs::create_dir_all(root).unwrap();
    let p = root.join("pack.seg");
    let t = Instant::now();
    { let mut f = File::create(&p).unwrap(); let mut at = 0; let mut i = 0; while at < (16 << 20) { let s = size(i); f.write_all(&data[..s]).unwrap(); at += s; i += 1; } }
    println!("pack: write 16 MB {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    use std::io::{Read, Seek, SeekFrom};
    for round in 0..2 {
        let t = Instant::now();
        let mut f = File::open(&p).unwrap();
        let mut buf = vec![0u8; 3072];
        for i in 0..200u64 { f.seek(SeekFrom::Start((i * 2654435761) % ((16 << 20) - 4096))).unwrap(); f.read_exact(&mut buf).unwrap(); }
        println!("pack: open + 200 random 3 KB reads #{round} {:.1} ms total", t.elapsed().as_secs_f64() * 1e3);
    }
    let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
    let t = Instant::now();
    for _ in 0..200 { f.write_all(&data[..3072 + 36]).unwrap(); f.sync_data().unwrap(); }
    println!("pack: append 3 KB + sync_data {:.2} ms each", t.elapsed().as_secs_f64() * 1e3 / 200.0);
    let t = Instant::now();
    for _ in 0..200 { f.write_all(&data[..3072 + 36]).unwrap(); }
    println!("pack: append 3 KB, no sync {:.3} ms each", t.elapsed().as_secs_f64() * 1e3 / 200.0);
    drop(f);
    let _ = fs::remove_file(&p);
}
