//! stdout/stderr helpers mirroring Python's `print()` / `print(..., file=sys.stderr)`.
//! Writes never panic on a closed pipe.

use serde_json::Value;
use std::cell::RefCell;
use std::io::Write;

thread_local! {
    static CAPTURE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// `contextlib.redirect_stdout(io.StringIO())`: run `f` with everything
/// written through [`println`] / [`print`] captured; returns `f`'s result and
/// the captured text. Nests. stderr is not captured.
pub fn capture<T>(f: impl FnOnce() -> T) -> (T, String) {
    CAPTURE.with(|c| c.borrow_mut().push(String::new()));
    let r = f();
    let text = CAPTURE.with(|c| c.borrow_mut().pop()).unwrap_or_default();
    (r, text)
}

fn captured(s: &str) -> bool {
    CAPTURE.with(|c| match c.borrow_mut().last_mut() {
        Some(buf) => {
            buf.push_str(s);
            true
        }
        None => false,
    })
}

/// `print(s)`
pub fn println(s: &str) {
    if captured(&format!("{s}\n")) {
        return;
    }
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.write_all(b"\n");
}

/// `print(s, end="")`
pub fn print(s: &str) {
    if captured(s) {
        return;
    }
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
}

/// `print(s, file=sys.stderr)`
pub fn eprintln(s: &str) {
    let _ = std::io::stdout().flush();
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(s.as_bytes());
    let _ = e.write_all(b"\n");
}

/// `print(json.dumps(v, indent=2))`
pub fn json2(v: &Value) {
    println(&crate::pyjson::dumps2(v));
}

/// `print(json.dumps(v))`
pub fn json1(v: &Value) {
    println(&crate::pyjson::dumps(v));
}

pub fn flush() {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

#[cfg(test)]
mod tests {
    #[test]
    fn capture_nests_and_restores() {
        let ((_, inner), outer) = super::capture(|| {
            super::println("a");
            let r = super::capture(|| super::print("b"));
            super::println("c");
            r
        });
        assert_eq!(inner, "b");
        assert_eq!(outer, "a\nc\n");
    }
}
