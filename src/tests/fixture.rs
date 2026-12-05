//! What tests write and look for: small PDFs and other files, and the
//! programs here.

use crate::render::{Done, Renderer};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A beamer 16:9 frame, in points.
pub const FRAME: (f32, f32) = (453.54, 255.12);

/// A PDF of `pages` 16:9 pages, each with a filled square so it renders to
/// something other than white.
pub fn pdf(pages: usize) -> Vec<u8> {
    let contents: Vec<String> = (0..pages)
        .map(|i| format!("0 0 1 rg {} 20 60 60 re f", 20 + 20 * i))
        .collect();
    with(&contents)
}

/// A PDF of 16:9 pages drawn by `contents`, one content stream each, with
/// Helvetica as font `/F1`. PDF's y grows up from the bottom of the page.
pub fn with(contents: &[impl AsRef<str>]) -> Vec<u8> {
    let (w, h) = FRAME;
    let pages = contents.len();
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            kids.join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (i, content) in contents.iter().enumerate() {
        let content = content.as_ref();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes(),
    );
    out
}

/// Write a `pages`-page PDF to `dir/deck.pdf`.
pub fn write(dir: &Path, pages: usize) -> PathBuf {
    write_pdf(dir, &pdf(pages))
}

pub fn write_pdf(dir: &Path, pdf: &[u8]) -> PathBuf {
    let path = dir.join("deck.pdf");
    std::fs::write(&path, pdf).expect("writing test PDF");
    path
}

/// A content stream writing `text` at (`x`, `y`) in `size`-point Helvetica.
pub fn text(x: f32, y: f32, size: f32, text: &str) -> String {
    format!("BT /F1 {size} Tf {x} {y} Td ({text}) Tj ET\n")
}

/// A one-page PDF that says "Hello".
pub fn hello() -> Vec<u8> {
    with(&[text(40., 200., 24., "Hello")])
}

#[cfg(feature = "speech")]
/// A PDF whose pages say `texts`, in 12-point lines.
pub fn saying(texts: &[&str]) -> Vec<u8> {
    let contents: Vec<String> = texts.iter().map(|t| text(40., 150., 12., t)).collect();
    with(&contents)
}

/// The renderer's next finished job.
pub fn next(renderer: &Renderer) -> Done {
    renderer
        .done
        .recv_timeout(Duration::from_secs(10))
        .expect("a render")
}

/// `text` written to `name` in `dir`.
pub fn write_text(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[cfg(feature = "markdown")]
/// Whether R is here, with knitr.
pub fn r_here() -> bool {
    std::process::Command::new("Rscript")
        .args(["-e", "stopifnot(requireNamespace('knitr', quietly = TRUE))"])
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(any(feature = "markdown", feature = "speech", feature = "summary"))]
/// A `sleep` this test run alone starts, so no other run's is taken for
/// it: a time with the run's id in it.
pub fn marked_sleep(whole: u32) -> String {
    format!("sleep {whole}.{}", std::process::id())
}

#[cfg(any(feature = "markdown", feature = "speech", feature = "summary"))]
/// Whether, within a few seconds, no process is left whose command ends in
/// `command`: one killed takes a moment to go.
pub fn gone(command: &str) -> bool {
    within_seconds(|| !running(command))
}

#[cfg(feature = "speech")]
/// Whether, within a few seconds, a process whose command ends in
/// `command` is running.
pub fn started(command: &str) -> bool {
    within_seconds(|| running(command))
}

#[cfg(any(feature = "markdown", feature = "speech", feature = "summary"))]
/// Whether `done` holds within a few seconds.
pub fn within_seconds(done: impl Fn() -> bool) -> bool {
    let start = std::time::Instant::now();
    while !done() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    done()
}

#[cfg(any(feature = "markdown", feature = "speech", feature = "summary"))]
/// Whether a process whose command ends in `command` is running.
fn running(command: &str) -> bool {
    // A dot is any character to pgrep, and the end is anchored, so no
    // longer time, as another run's, matches.
    let pattern = format!("{}$", command.replace('.', "\\."));
    std::process::Command::new("pgrep")
        .args(["-f", &pattern])
        .output()
        .is_ok_and(|o| !o.stdout.is_empty())
}

/// A script named `name` in `dir`, saying `body`, that can be run, written by `sh`
/// rather than here. While another test's thread is between forking a
/// child and that child running its program, the child holds every file
/// this process has open; a script written here could be open for writing
/// in it still when run, and Linux refuses to run that: "Text file busy".
#[cfg(unix)]
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let path = dir.join(name);
    let mut sh = Command::new("sh")
        .args(["-c", r#"cat > "$1" && chmod -- 755 "$1""#, "sh"])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    // Failing, sh may close its input first: what it says is what counts.
    let _ = sh.stdin.take().unwrap().write_all(body.as_bytes());
    assert!(sh.wait().unwrap().success(), "writing {}", path.display());
    path
}

/// A fake `lp` in `dir` that writes each argument it is given, a line
/// each, to `dir/args`, what it reads to `dir/printed.pdf`, and says what
/// CUPS's says.
#[cfg(unix)]
pub fn fake_lp(dir: &Path) -> PathBuf {
    // Its folder found from where it is, so no path is written into it to
    // be read by the shell; its arguments written by printf, which, unlike
    // dash's echo, takes none of them for its own.
    script(
        dir,
        "lp",
        r#"#!/bin/sh
d=$(dirname "$0")
printf '%s\n' "$@" >> "$d/args"
cat > "$d/printed.pdf"
echo 'request id is Office-7 (1 file(s))'
"#,
    )
}

#[cfg(feature = "sign")]
#[path = "fixture/forms.rs"]
mod forms;
#[cfg(feature = "sign")]
pub use forms::{form, printed, printed_twice, ticks};
