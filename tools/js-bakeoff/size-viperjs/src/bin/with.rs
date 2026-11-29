// A full engine evaluating stdin, as M0's size_with_qjs.
use std::io::Read;
fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let mut e = viperjs::api::Engine::new();
    match e.eval(&s) {
        Ok(v) => println!("{}", e.text(v).unwrap_or_default()),
        Err(err) => println!("{err:?}"),
    }
}
