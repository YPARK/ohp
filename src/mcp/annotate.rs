//! Annotating, filling in and signing a PDF through MCP, as `A` does on
//! screen: its form's fields filled, and a signature, text, the date,
//! ✓ ✕ ● put on its pages, in a copy beside it.
//!
//! Each call fills all the values and draws all the marks it is given
//! afresh on the PDF, its own bytes kept, into the copy: so what is moved,
//! sized or taken back is the next call's list, changed, as the copy on
//! screen is the original with all that is put.

use super::{Server, from_one, number, reply, resolve};
use crate::control::{self, Request};
use crate::form::detect::{self, Blank, Blanks};
use crate::form::{self, Answer, FormField, Kind};
use crate::render::{self, Deck};
use crate::sign::{self, Mark, Original, Signature, What};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The most pages looked over for blanks at once: a form is short, and a
/// long PDF is looked over a page at a time.
const MAX_LOOKED: usize = 60;

impl Server {
    /// The PDF `args` name, else the one on screen, and as it was before
    /// anything was put on it.
    fn pdf_to_sign(&mut self, args: &Value) -> Result<(std::sync::Arc<Deck>, Original), String> {
        // On screen, a copy made here stands for the PDF it was made from:
        // marks are drawn afresh on that, not added to the copy.
        let shown = match args.get("path") {
            None => self.running().and_then(|s| self.original_of(&s.files)),
            Some(_) => None,
        };
        let deck = match shown {
            Some(original) => self.deck(&serde_json::json!({"path": original}))?,
            None => self.deck(args)?,
        };
        if !render::pdf(&deck.paths) || deck.paths.len() != 1 {
            return Err("only a PDF is annotated: name one with `path`".into());
        }
        let original = Original::read(&deck.data).map_err(|e| format!("cannot sign it: {e:#}"))?;
        Ok((deck, original))
    }

    /// Its form fields, the blanks printed on it, and what there is to
    /// sign with.
    pub(super) fn fields(&mut self, args: &Value) -> Result<String, String> {
        let (deck, original) = self.pdf_to_sign(args)?;
        let pages: Vec<usize> = match number(args, "page")? {
            Some(_) => vec![self.page(args, &deck)?],
            None => (0..deck.pages).collect(),
        };
        let form = form::read(&original);
        let looked = pages.len() <= MAX_LOOKED;
        // A form's fields named by the words printed beside them; on a
        // form with none, the blanks printed on it.
        let none = || vec![Vec::new(); pages.len()];
        let (blanks, labels) = match (looked, form.is_empty()) {
            (false, _) => (none(), Default::default()),
            (true, true) => (
                detect::blanks(deck.data.clone(), &pages),
                Default::default(),
            ),
            (true, false) => (none(), detect::labels(deck.data.clone(), &form, &pages)),
        };
        let mut out = format!(
            "{}: {} pages; points from each page's top left, as it is shown\n",
            render::shown(&deck.paths),
            deck.pages
        );
        let (mut any_field, mut any_blank) = (false, false);
        for (&page, blanks) in pages.iter().zip(&blanks) {
            match deck.sizes.get(page) {
                Some((w, h)) => out.push_str(&format!("page {}: {w:.0}×{h:.0} pt\n", page + 1)),
                None => out.push_str(&format!("page {}\n", page + 1)),
            }
            let lines = (form.iter().enumerate())
                .filter_map(|(i, f)| field_line(f, page, labels.get(&(i, page))));
            for line in lines {
                any_field = true;
                out.push_str(&format!("  {line}\n"));
            }
            for b in blanks {
                any_blank = true;
                out.push_str(&format!("  {}\n", blank_line(b)));
            }
        }
        if !looked {
            out.push_str(&format!(
                "blanks and labels printed are looked for on {MAX_LOOKED} pages at most: give `page` to look on one\n"
            ));
        }
        if any_field {
            out.push_str(
                "fill fields with annotate's `values`, by name: text, true or false for a check box, an option for radio buttons and drop-downs, a list for a list of many; put a signature in a signature or text field with a mark's `field`\n",
            );
        }
        if any_blank {
            out.push_str(
                "blanks are printed, not fields: put text, a signature or ✓ ✕ ● in one with a mark's `field`, by its name\n",
            );
        }
        if !any_field && !any_blank {
            out.push_str("no form fields, nor blanks printed to fill: put marks at x, y\n");
        }
        let config = self.config.as_deref();
        out.push_str(&match sign::kept(config) {
            Some(path) => format!("signature: {}\n", path.display()),
            None => "signature: none kept; give `signature`, an image of one, to put it\n".into(),
        });
        let typed = sign::typed(config);
        if !typed.is_empty() {
            out.push_str(&format!("typed before: {}\n", typed.join(" · ")));
        }
        let sizes = sign::sizes(config);
        out.push_str(&format!(
            "today: {}\nsizes put at: signature {}, text {}, ✓ ✕ ● {}\n",
            sign::today(),
            sizes.of(sign::Kind::Signature),
            sizes.of(sign::Kind::Text),
            sizes.of(sign::Kind::Mark),
        ));
        Ok(out)
    }

    /// Fill `values` into the PDF's form and put `marks` on it, into its
    /// copy.
    pub(super) fn annotate(&mut self, args: &Value) -> Result<String, String> {
        let (deck, original) = self.pdf_to_sign(args)?;
        let specs = args
            .get("marks")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let values = answers(args)?;
        if specs.is_empty() && values.is_empty() {
            return Err(
                "say what to put or fill: `marks`, a list of them, or `values`, fields by name"
                    .into(),
            );
        }
        let path = &deck.paths[0];
        let copy = copy(path, args)?;
        let form = form::read(&original);
        let first_pages: Vec<usize> = (0..deck.pages.min(MAX_LOOKED)).collect();
        // Each page's blanks, looked for once a mark may go in one there.
        let mut blanks = Blanks::new(deck.data.clone(), &form);
        let warnings = match form::check(&form, &values) {
            Ok(warnings) => warnings,
            Err(why) => {
                // A blank named, as if it were a field.
                let blank = values
                    .iter()
                    .find(|(name, _)| blanks.named(name, &first_pages).is_some());
                return Err(match blank {
                    Some((name, _)) => format!(
                        "{name:?} is a blank printed on the form, not a field: put text or a mark in it with a mark's `field` {name:?}"
                    ),
                    None => why,
                });
            }
        };
        let config = self.config.clone();
        let config = config.as_deref();
        let signature = signature(args, config, specs)?;
        let sizes = sign::sizes(config);
        let to_put = Put {
            deck: &deck,
            form: &form,
            sizes: &sizes,
            signature: signature.as_ref(),
        };
        let mut marks = Vec::new();
        let mut lines = Vec::new();
        for (i, spec) in specs.iter().enumerate() {
            let (mark, field) = self
                .mark(spec, &to_put, &mut blanks)
                .map_err(|why| format!("mark {}: {why}", i + 1))?;
            let [x0, y0, x1, y1] = sign::bounds(&mark, signature.as_ref());
            let fitted = field.map_or(String::new(), |f| format!(", fitted to {f}"));
            lines.push(format!(
                "{}. {} on page {}, over [{x0:.1}, {y0:.1}, {x1:.1}, {y1:.1}] pt at {:.0}%{fitted}",
                i + 1,
                shown(&mark.what),
                mark.page + 1,
                mark.scale * 100.
            ));
            marks.push(mark);
        }
        // Written over only if made here, from this PDF, and not changed
        // since, as by `A` signing it on screen; else only if asked.
        let ours = self
            .written
            .get(&copy)
            .is_some_and(|(from, stamp)| from == path && *stamp == render::stamp(&copy));
        let replace = args.get("replace").and_then(Value::as_bool) == Some(true);
        if copy.exists() && !ours && !replace {
            return Err(format!(
                "{} is there already, and not as annotate left it: give another `suffix` or `name`, or `replace` true to write over it",
                copy.display()
            ));
        }
        let pdf = sign::stamp(&original, &marks, &values, signature.as_ref())
            .map_err(|e| format!("cannot sign it: {e:#}"))?;
        crate::write(&copy, &pdf).map_err(|e| format!("cannot write {}: {e}", copy.display()))?;
        self.written
            .insert(copy.clone(), (path.clone(), render::stamp(&copy)));
        let mut kept = None;
        if let Some(s) = &signature
            && args.get("signature").is_some()
            && args.get("keep_signature").and_then(Value::as_bool) == Some(true)
        {
            kept = Some(match sign::keep(config, s) {
                Ok(at) => format!("signature kept for next time in {}\n", at.display()),
                Err(e) => format!("signature not kept: {e:#}\n"),
            });
        }
        let mut done = Vec::new();
        if !values.is_empty() {
            done.push(format!("filled {} fields", values.len()));
        }
        if !marks.is_empty() {
            done.push(format!("put {}", marks.len()));
        }
        let mut out = format!("{} into {}:\n", done.join(" and "), copy.display());
        // The values as the copy has them, read back.
        let filled = lopdf::Document::load_mem(&pdf)
            .map(|d| form::read_doc(&d))
            .unwrap_or_default();
        for (name, _) in &values {
            let value = filled
                .iter()
                .find(|f| &f.name == name)
                .map_or(Vec::new(), |f| f.value.clone());
            let value = match value.is_empty() {
                true => "nothing".to_string(),
                false => value
                    .iter()
                    .map(|v| format!("{v:?}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            out.push_str(&format!("  {name:?} = {value}\n"));
        }
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
        for w in warnings {
            out.push_str(&format!("{w}\n"));
        }
        out.push_str(kept.as_deref().unwrap_or(""));
        // On screen, the copy, reread as it changes, is turned to the first
        // mark, or field filled. The PDF itself is not swapped for it: `A`
        // may be signing it.
        let shown = self.running().map(|s| s.files);
        let page = marks.first().map(|m| m.page).or_else(|| {
            let first = &values.first()?.0;
            Some(
                form.iter()
                    .find(|f| &f.name == first)?
                    .widgets
                    .first()?
                    .page,
            )
        });
        if shown.as_deref() == Some(std::slice::from_ref(&copy)) {
            let page = page.unwrap_or(0);
            let answer = control::ask(&Request::Goto(page)).unwrap_or_default();
            match reply(&answer) {
                Ok(_) => out.push_str(&format!("ohp shows it, at page {}\n", page + 1)),
                Err(why) => out.push_str(&format!("ohp shows it, but did not turn: {why}\n")),
            }
        } else if shown.as_deref() == Some(std::slice::from_ref(path)) {
            out.push_str("ohp shows the PDF: `open` the copy to show it\n");
        }
        out.push_str(&format!(
            "`render` it, path {:?}, to see it; to change what is filled or put, annotate {:?} again with the values or marks changed",
            copy.display().to_string(),
            path.display().to_string()
        ));
        Ok(out)
    }

    /// The mark `spec` says, as it is put; the field or blank it was
    /// fitted to.
    fn mark(
        &mut self,
        spec: &Value,
        put: &Put,
        blanks: &mut Blanks,
    ) -> Result<(Mark, Option<String>), String> {
        let Put {
            deck,
            form,
            sizes,
            signature,
        } = *put;
        let what = match spec.get("what").and_then(Value::as_str) {
            Some("signature") => What::Signature,
            Some("date") => What::Text(sign::today()),
            Some(kind @ ("text" | "script")) => {
                let text = spec.get("text").and_then(Value::as_str).unwrap_or("");
                let text = text.trim();
                if text.is_empty() || text.contains('\n') {
                    return Err(format!("give {kind} one line of `text`"));
                }
                if !sign::settable(text) {
                    let font = if kind == "script" {
                        "the script"
                    } else {
                        "Helvetica"
                    };
                    return Err(format!("{font} has not every letter of {text:?}"));
                }
                match kind {
                    "script" => What::Script(text.to_string()),
                    _ => What::Text(text.to_string()),
                }
            }
            Some("check") => What::Check,
            Some("cross") => What::Cross,
            Some("dot") => What::Dot,
            Some(other) => return Err(format!("cannot put a {other:?}")),
            None => {
                return Err(
                    "say what it is: `what`, signature, script, text, date, check, cross or dot"
                        .into(),
                );
            }
        };
        let scale = match spec.get("size") {
            None | Some(Value::Null) => sizes.of(what.kind()),
            Some(v) => v
                .as_f64()
                .filter(|s| s.is_finite() && *s > 0.)
                .map(|s| (s as f32).clamp(sign::SMALLEST, sign::LARGEST))
                .ok_or_else(|| format!("`size` is a scale, 1 its own size, not {v}"))?,
        };
        // In a field or a blank named: its page, and its box.
        if let Some(name) = spec.get("field").and_then(Value::as_str) {
            // On the page it says, else the first it is on: blanks are
            // looked for on the first pages only.
            let pages: Vec<usize> = match number(spec, "page")?.map(from_one).transpose()? {
                Some(page) => (page < deck.pages).then_some(page).into_iter().collect(),
                None => (0..deck.pages).collect(),
            };
            let field = pages.iter().find_map(|&p| {
                let fields = sign::fields(form, p);
                let f = fields.iter().find(|f| f.name.as_deref() == Some(name))?;
                Some((p, f.shown, format!("field {name:?}")))
            });
            let blank = || {
                let looked = &pages[..pages.len().min(MAX_LOOKED)];
                (blanks.named(name, looked))
                    .map(|b| (b.page, b.shown, format!("the blank {name:?}")))
            };
            let Some((page, shown, said)) = field.or_else(blank) else {
                return Err(match form.iter().find(|f| f.name == name) {
                    Some(f)
                        if matches!(f.kind, Kind::Check | Kind::Radio | Kind::Choice { .. }) =>
                    {
                        format!("{name:?} is a field to fill with `values`, not to put a mark in")
                    }
                    Some(_) => format!("{name:?} is a field no one may type or sign in"),
                    None => format!("no field or blank is named {name:?}: `fields` lists them"),
                });
            };
            let [x0, y0, x1, y1] = shown;
            let mark = Mark {
                scale,
                ..Mark::new(page, ((x0 + x1) / 2., (y0 + y1) / 2.), what)
            };
            return Ok((sign::fit_to(mark, shown, signature), Some(said)));
        }
        let page = self.page(spec, deck)?;
        let coordinate = |key: &str| {
            spec.get(key)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
                .map(|n| n as f32)
                .ok_or_else(|| format!("say where: `{key}`, in points, or a `field`"))
        };
        let at = (coordinate("x")?, coordinate("y")?);
        let (w, h) = deck.sizes[page];
        if !(0. ..=w).contains(&at.0) || !(0. ..=h).contains(&at.1) {
            return Err(format!(
                "({}, {}) is off page {}, {w:.0}×{h:.0} pt, counted from its top left",
                at.0,
                at.1,
                page + 1
            ));
        }
        let mark = Mark {
            scale,
            ..Mark::new(page, at, what)
        };
        if spec.get("fit").and_then(Value::as_bool) == Some(false) {
            return Ok((mark, None));
        }
        let (mark, field) = sign::place(form, mark, signature);
        if field.is_some() {
            return Ok((mark, Some("the form field there".into())));
        }
        Ok(
            match sign::in_blank(mark.clone(), blanks.on(page), signature) {
                Some((mark, b)) => (mark, Some(format!("the blank {:?}", b.name))),
                None => (mark, None),
            },
        )
    }
}

/// What marks are put with: the PDF, its form, the sizes each kind is put
/// at, and the signature.
#[derive(Clone, Copy)]
struct Put<'a> {
    deck: &'a Deck,
    form: &'a [FormField],
    sizes: &'a sign::Sizes,
    signature: Option<&'a Signature>,
}

/// The values `args` fills the form with, by field name: text, true or
/// false, a list of options, or null to clear.
fn answers(args: &Value) -> Result<Vec<(String, Answer)>, String> {
    let Some(values) = args.get("values") else {
        return Ok(Vec::new());
    };
    let values = values
        .as_object()
        .ok_or("`values` are the fields to fill, by name: {\"name\": \"Ada\"}")?;
    values
        .iter()
        .map(|(name, v)| {
            let answer = match v {
                Value::String(t) => Answer::Text(t.clone()),
                Value::Bool(on) => Answer::On(*on),
                Value::Null => Answer::Text(String::new()),
                Value::Number(n) => Answer::Text(n.to_string()),
                Value::Array(many) => Answer::Many(
                    many.iter()
                        .map(|o| o.as_str().map(String::from))
                        .collect::<Option<_>>()
                        .ok_or_else(|| format!("{name:?}: a list of options, each text"))?,
                ),
                Value::Object(_) => {
                    return Err(format!(
                        "{name:?}: text, true or false, or a list of options, not {v}"
                    ));
                }
            };
            Ok((name.clone(), answer))
        })
        .collect()
}

/// The signature to sign with: the image `args` name, else the one kept;
/// none if no mark is one.
fn signature(
    args: &Value,
    config: Option<&Path>,
    specs: &[Value],
) -> Result<Option<Signature>, String> {
    let signs = specs
        .iter()
        .any(|m| m.get("what").and_then(Value::as_str) == Some("signature"));
    if !signs {
        return Ok(None);
    }
    let path = match args.get("signature").and_then(Value::as_str) {
        Some(path) => resolve(path)?,
        None => sign::kept(config).ok_or(
            "no signature is kept: give `signature`, a PNG of one, or a photo or scan of it on paper",
        )?,
    };
    let signature = Signature::read(&path).map_err(|e| format!("{}: {e:#}", path.display()))?;
    Ok(Some(signature))
}

/// The copy of `path` what is filled and put goes in, beside it: its name
/// with `args`' `suffix` added, or `name`, as the user says each time;
/// never `path` itself, which is kept as it is.
fn copy(path: &Path, args: &Value) -> Result<PathBuf, String> {
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .filter(|t| !t.trim().trim_start_matches(['-', '_', ' ']).is_empty())
    };
    let copy = match (text("name"), text("suffix")) {
        (Some(name), _) => sign::named(&sign::copy_of(path, sign::SIGNED), name),
        (None, Some(suffix)) => sign::copy_of(path, suffix),
        (None, None) => {
            return Err(format!(
                "ask the user what to add to the file's name for the copy (as {} for `suffix` \"filled\"), and give it as `suffix`, or the whole `name`: they choose it each time",
                render::name(&sign::copy_of(path, "filled"))
            ));
        }
    };
    let same = std::fs::canonicalize(&copy).ok() == std::fs::canonicalize(path).ok();
    if same {
        return Err("the copy cannot be the PDF itself: give another `suffix` or `name`".into());
    }
    Ok(copy)
}

/// What a mark is, as it is said.
fn shown(what: &What) -> String {
    match what {
        What::Signature => "the signature".into(),
        What::Text(t) => format!("{t:?}"),
        What::Script(t) => format!("{t:?} typed as a signature"),
        What::Check => "✓".into(),
        What::Cross => "✕".into(),
        What::Dot => "●".into(),
    }
}

/// A box, as `fields` lists boxes.
fn boxed([x0, y0, x1, y1]: [f32; 4]) -> String {
    format!("[{x0:.1}, {y0:.1}, {x1:.1}, {y1:.1}]")
}

/// Field `f` as `fields` lists it on `page`, if it is shown there: what it
/// is, its name, the words printed beside it, its box, and what it holds
/// and can.
fn field_line(f: &FormField, page: usize, label: Option<&String>) -> Option<String> {
    let on: Vec<&form::Widget> = f.widgets.iter().filter(|w| w.page == page).collect();
    let first = on.first()?;
    let mut extra = Vec::new();
    let kind = match &f.kind {
        Kind::Text {
            multiline,
            comb,
            max_len,
        } => {
            match (comb, max_len) {
                (true, Some(n)) => extra.push(format!("{n} cells")),
                (false, Some(n)) => extra.push(format!("at most {n} letters")),
                _ => {}
            }
            if *multiline {
                extra.push("many lines".into());
            }
            "text field"
        }
        Kind::Signature => "signature field",
        Kind::Check => "check box",
        Kind::Radio => "radio buttons",
        Kind::Choice {
            combo: true,
            editable: true,
            ..
        } => "drop-down, typed in too,",
        Kind::Choice { combo: true, .. } => "drop-down",
        Kind::Choice { multi: true, .. } => "list of many",
        Kind::Choice { .. } => "list",
        Kind::Button => return None,
    };
    let at = match f.kind {
        Kind::Radio => on
            .iter()
            .map(|w| {
                format!(
                    "{:?} at {}",
                    w.export.as_deref().unwrap_or(""),
                    boxed(w.shown)
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ if on.len() > 1 => format!("{}, and {} more boxes", boxed(first.shown), on.len() - 1),
        _ => boxed(first.shown),
    };
    let mut line = format!("{kind} {:?}", f.name);
    if let Some(label) = label.filter(|l| **l != f.name) {
        line.push_str(&format!(" by {label:?}"));
    }
    line.push_str(&format!(": {at}"));
    let quoted = |all: &[String]| {
        all.iter()
            .map(|v| format!("{v:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (&f.kind, f.value.is_empty()) {
        (Kind::Signature, false) => line.push_str(" (signed)"),
        (Kind::Signature, true) => {}
        (Kind::Check | Kind::Radio, true) => line.push_str(" = off"),
        (_, true) => {}
        (_, false) => line.push_str(&format!(" = {}", quoted(&f.value))),
    }
    if matches!(f.kind, Kind::Check | Kind::Choice { .. }) {
        extra.push(format!("options {}", quoted(&f.choices())));
    }
    if f.read_only {
        extra.push("read-only".into());
    }
    if f.required {
        extra.push("required".into());
    }
    if !extra.is_empty() {
        line.push_str(&format!("; {}", extra.join("; ")));
    }
    Some(line)
}

/// A blank found, as `fields` lists it.
fn blank_line(b: &Blank) -> String {
    let kind = match b.kind {
        detect::Kind::Text => "blank to write on".to_string(),
        detect::Kind::Check => "box to tick".to_string(),
        detect::Kind::Comb(n) => format!("blank of {n} cells"),
    };
    format!("{kind} {:?}: {}", b.name, boxed(b.shown))
}
