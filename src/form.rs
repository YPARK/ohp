//! A PDF's form: every field in it, read as a reader shows it, and filled
//! in, as a form is filled in a reader, rather than drawn over.
//!
//! A field's value is written where readers and the programs that collect
//! forms look for it, `/V`, and each of its widgets is drawn afresh with
//! it, so every reader shows the same. All values asked for are checked
//! against their fields before any is written: a value a field cannot
//! take is refused, saying what it can. They are written in the update
//! `sign::stamp` appends to a copy of the PDF, its own bytes kept.
//!
//! Text is drawn in Helvetica, as the marks are. A letter it lacks is
//! kept in the value, drawn as `?`, and other readers asked to draw the
//! field again from its value, with fonts that have it.
//!
//! Where a form has no fields, `detect` finds the blanks printed on it.

use crate::sign::{self, Original, View};
use anyhow::bail;
use lopdf::{Dictionary, Document, IncrementalDocument, Object, ObjectId, Stream, dictionary};
use std::collections::HashMap;

pub mod detect;
mod drawn;
mod raster;

/// What a field takes.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Text: on many lines, or one; in comb cells, a letter each.
    Text {
        multiline: bool,
        comb: bool,
        max_len: Option<usize>,
    },
    Check,
    Radio,
    /// A drop-down, `combo`, maybe typed in, or a list, maybe of many.
    Choice {
        combo: bool,
        editable: bool,
        multi: bool,
    },
    Signature,
    /// A push button: nothing to fill.
    Button,
}

/// An option of a choice: the value written, and what is shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Opt {
    pub value: String,
    pub label: String,
}

/// Where a field is shown: one of its widgets.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub page: usize,
    /// Its box, `[left, top, right, bottom]` in points from the top left
    /// of its page as shown.
    pub shown: [f32; 4],
    /// A check box's or radio button's state when on, as its looks name
    /// it, and the value it stands for.
    pub on: Option<String>,
    pub export: Option<String>,
    pub(crate) id: ObjectId,
}

/// A field of the form.
#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    /// Its whole name, as `applicant.first` for `first` under `applicant`.
    pub name: String,
    pub kind: Kind,
    /// What it holds: text, the value of the button on, or the options
    /// picked; nothing when empty, off or unsigned. A signature's is
    /// `signed`, once it is.
    pub value: Vec<String>,
    /// A choice's options.
    pub options: Vec<Opt>,
    pub read_only: bool,
    pub required: bool,
    pub widgets: Vec<Widget>,
    pub(crate) id: ObjectId,
}

impl FormField {
    /// A check box's or radio group's values, one for each button that
    /// stands for its own, in the order they are shown.
    pub fn export_values(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for w in &self.widgets {
            if let Some(e) = &w.export
                && !out.contains(e)
            {
                out.push(e.clone());
            }
        }
        out
    }

    /// The values it can be given, as `fields` lists them.
    pub fn choices(&self) -> Vec<String> {
        match self.kind {
            Kind::Check | Kind::Radio => self.export_values(),
            Kind::Choice { .. } => self.options.iter().map(|o| o.label.clone()).collect(),
            _ => Vec::new(),
        }
    }
}

/// A value to fill a field with.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Text; an option, by its value or its label; a button's value.
    Text(String),
    /// A check box on or off; a radio group cleared, with false.
    On(bool),
    /// The options picked of a list of many.
    Many(Vec<String>),
}

/// Field flags, `/Ff`, and annotation flags, `/F`.
const READ_ONLY: i64 = 1;
const REQUIRED: i64 = 1 << 1;
const MULTILINE: i64 = 1 << 12;
const PASSWORD: i64 = 1 << 13;
const RADIO: i64 = 1 << 15;
const PUSH: i64 = 1 << 16;
const COMBO: i64 = 1 << 17;
const EDIT: i64 = 1 << 18;
const MULTI: i64 = 1 << 21;
const COMB: i64 = 1 << 24;
const HIDDEN: i64 = 2;
const NO_VIEW: i64 = 32;

/// How deep a field tree is followed: deeper is a loop, or malice.
const DEPTH: usize = 32;

/// Every field of `original`, as it was before anything was filled.
pub fn read(original: &Original) -> Vec<FormField> {
    read_doc(original.doc())
}

/// Every field of `doc` with a widget shown on a page, in the order its
/// pages list their widgets.
pub(crate) fn read_doc(doc: &Document) -> Vec<FormField> {
    let mut fields: Vec<FormField> = Vec::new();
    let mut at: HashMap<ObjectId, usize> = HashMap::new();
    for (page, (_, &page_id)) in doc.get_pages().iter().enumerate() {
        let view = sign::page_view(doc, page_id);
        for widget_id in annots(doc, page_id) {
            let Ok(widget) = doc.get_dictionary(widget_id) else {
                continue;
            };
            let Some(field_id) = field_of(doc, widget_id, widget) else {
                continue;
            };
            let Ok(field) = doc.get_dictionary(field_id) else {
                continue;
            };
            let flags = widget.get(b"F").and_then(Object::as_i64).unwrap_or(0);
            let Some(shown) = shown_box(widget, view) else {
                continue;
            };
            if flags & (HIDDEN | NO_VIEW) != 0 {
                continue;
            }
            let i = match at.get(&field_id) {
                Some(&i) => i,
                None => {
                    let Some(f) = new_field(doc, field_id, field) else {
                        continue;
                    };
                    fields.push(f);
                    at.insert(field_id, fields.len() - 1);
                    fields.len() - 1
                }
            };
            let f = &mut fields[i];
            let on = matches!(f.kind, Kind::Check | Kind::Radio)
                .then(|| on_state(doc, widget, &f.kind, f.widgets.len()));
            let export = on.as_ref().map(|on| export_of(doc, field, on));
            f.widgets.push(Widget {
                page,
                shown,
                on,
                export,
                id: widget_id,
            });
        }
    }
    for f in &mut fields {
        f.value = value_of(doc, f);
    }
    fields
}

/// The widgets page `page_id` lists, each by its object.
fn annots(doc: &Document, page_id: ObjectId) -> Vec<ObjectId> {
    let annots = (doc.get_dictionary(page_id).ok())
        .and_then(|page| page.get(b"Annots").ok())
        .and_then(|a| doc.dereference(a).ok())
        .and_then(|(_, a)| a.as_array().ok());
    annots
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_reference().ok())
        .collect()
}

/// The field a widget is of: itself, when it has a name of its own or
/// nothing above it, else the one above it, though it repeat that one's
/// type; none if it is not a widget, or of no field.
fn field_of(doc: &Document, id: ObjectId, widget: &Dictionary) -> Option<ObjectId> {
    let subtype = widget.get(b"Subtype").and_then(Object::as_name).ok();
    if subtype.is_some_and(|s| s != b"Widget") {
        return None;
    }
    let parent = widget.get(b"Parent").and_then(Object::as_reference).ok();
    let field = match parent {
        Some(parent) if !widget.has(b"T") => parent,
        _ => id,
    };
    // A field of no type, as a widget alone, is no field.
    inherited(doc, doc.get_dictionary(field).ok()?, b"FT")?;
    Some(field)
}

/// A field read, its widgets yet to be.
fn new_field(doc: &Document, id: ObjectId, field: &Dictionary) -> Option<FormField> {
    let ft = inherited(doc, field, b"FT")?.as_name().ok()?;
    let flags = inherited(doc, field, b"Ff")
        .and_then(|f| f.as_i64().ok())
        .unwrap_or(0);
    let max_len = inherited(doc, field, b"MaxLen")
        .and_then(|m| m.as_i64().ok())
        .filter(|&m| m > 0)
        .map(|m| m as usize);
    let kind = match ft {
        b"Tx" => Kind::Text {
            multiline: flags & MULTILINE != 0,
            comb: flags & COMB != 0 && max_len.is_some(),
            max_len,
        },
        b"Btn" if flags & PUSH != 0 => Kind::Button,
        b"Btn" if flags & RADIO != 0 => Kind::Radio,
        b"Btn" => Kind::Check,
        b"Ch" => Kind::Choice {
            combo: flags & COMBO != 0,
            editable: flags & COMBO != 0 && flags & EDIT != 0,
            multi: flags & COMBO == 0 && flags & MULTI != 0,
        },
        b"Sig" => Kind::Signature,
        _ => return None,
    };
    let options = match kind {
        Kind::Choice { .. } => options(doc, field),
        _ => Vec::new(),
    };
    Some(FormField {
        name: name(doc, field).unwrap_or_default(),
        kind,
        value: Vec::new(),
        options,
        read_only: flags & READ_ONLY != 0,
        required: flags & REQUIRED != 0,
        widgets: Vec::new(),
        id,
    })
}

/// A field's `key`, as it has it or a field above it does.
pub(crate) fn inherited<'a>(
    doc: &'a Document,
    field: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Object> {
    let mut at = field;
    for _ in 0..DEPTH {
        if let Ok(value) = at.get(key) {
            return doc.dereference(value).ok().map(|(_, v)| v);
        }
        let parent = at.get(b"Parent").ok()?;
        at = doc.dereference(parent).ok()?.1.as_dict().ok()?;
    }
    None
}

/// A field's whole name: its `/T`, and those of the fields above it,
/// joined by dots.
fn name(doc: &Document, field: &Dictionary) -> Option<String> {
    let mut parts = Vec::new();
    let mut at = field;
    for _ in 0..DEPTH {
        if let Some(t) = at
            .get(b"T")
            .ok()
            .and_then(|t| lopdf::decode_text_string(t).ok())
        {
            parts.push(t);
        }
        let Some(parent) = at.get(b"Parent").ok().and_then(|p| doc.dereference(p).ok()) else {
            break;
        };
        let Ok(parent) = parent.1.as_dict() else {
            break;
        };
        at = parent;
    }
    parts.reverse();
    (!parts.is_empty()).then(|| parts.join("."))
}

/// A widget's box as shown, unless it has none or one too small to see.
fn shown_box(widget: &Dictionary, view: View) -> Option<[f32; 4]> {
    let rect = widget.get(b"Rect").ok()?.as_array().ok()?;
    let n: Vec<f32> = rect.iter().filter_map(|n| n.as_float().ok()).collect();
    let [x0, y0, x1, y1] = <[f32; 4]>::try_from(n).ok()?;
    if (x1 - x0).abs() < 1. || (y1 - y0).abs() < 1. {
        return None;
    }
    let (a, b) = (view.shown((x0, y0)), view.shown((x1, y1)));
    Some([a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)])
}

/// A button widget's normal looks, one for each state it can be in.
fn states<'a>(doc: &'a Document, widget: &'a Dictionary) -> Option<&'a Dictionary> {
    let ap = doc
        .dereference(widget.get(b"AP").ok()?)
        .ok()?
        .1
        .as_dict()
        .ok()?;
    doc.dereference(ap.get(b"N").ok()?).ok()?.1.as_dict().ok()
}

/// The state a button's widget is on in: the one of its looks not Off;
/// with no looks, `Yes` for a check box, and for a radio button its place
/// in the group, as `/Opt` counts them.
fn on_state(doc: &Document, widget: &Dictionary, kind: &Kind, nth: usize) -> String {
    let looks = states(doc, widget);
    let named = looks.and_then(|n| {
        n.iter()
            .map(|(k, _)| k)
            .find(|k| k.as_slice() != b"Off")
            .map(|k| String::from_utf8_lossy(k).into_owned())
    });
    named.unwrap_or_else(|| match kind {
        Kind::Radio => nth.to_string(),
        _ => "Yes".into(),
    })
}

/// The value a button on in state `on` stands for: its option in the
/// field's `/Opt`, when the states count them, else the state's name.
fn export_of(doc: &Document, field: &Dictionary, on: &str) -> String {
    let opt = inherited(doc, field, b"Opt").and_then(|o| o.as_array().ok());
    let n = on.parse::<usize>().ok();
    opt.zip(n)
        .and_then(|(opt, n)| opt.get(n))
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| lopdf::decode_text_string(o).ok())
        .unwrap_or_else(|| on.to_string())
}

/// A choice's options, as `/Opt` gives them: each a value, or a value and
/// what is shown for it.
fn options(doc: &Document, field: &Dictionary) -> Vec<Opt> {
    let Some(opt) = inherited(doc, field, b"Opt").and_then(|o| o.as_array().ok()) else {
        return Vec::new();
    };
    let text = |o: &Object| {
        doc.dereference(o)
            .ok()
            .and_then(|(_, o)| lopdf::decode_text_string(o).ok())
    };
    opt.iter()
        .filter_map(|o| match doc.dereference(o).ok()?.1 {
            Object::Array(pair) if pair.len() == 2 => Some(Opt {
                value: text(&pair[0])?,
                label: text(&pair[1])?,
            }),
            other => {
                let t = text(other)?;
                Some(Opt {
                    value: t.clone(),
                    label: t,
                })
            }
        })
        .collect()
}

/// What field `f` of `doc` holds.
fn value_of(doc: &Document, f: &FormField) -> Vec<String> {
    let Ok(field) = doc.get_dictionary(f.id) else {
        return Vec::new();
    };
    let v = inherited(doc, field, b"V");
    match f.kind {
        Kind::Signature => v.map(|_| vec!["signed".to_string()]).unwrap_or_default(),
        Kind::Button => Vec::new(),
        Kind::Check | Kind::Radio => {
            let Some(on) = v.and_then(|v| v.as_name().ok()).filter(|n| *n != b"Off") else {
                return Vec::new();
            };
            let on = String::from_utf8_lossy(on);
            let export = f.widgets.iter().find(|w| w.on.as_deref() == Some(&*on));
            vec![
                export
                    .and_then(|w| w.export.clone())
                    .unwrap_or_else(|| on.into_owned()),
            ]
        }
        Kind::Text { .. } | Kind::Choice { .. } => match v {
            Some(Object::Array(many)) => many
                .iter()
                .filter_map(|o| lopdf::decode_text_string(o).ok())
                .collect(),
            Some(one) => lopdf::decode_text_string(one)
                .ok()
                .filter(|t| !t.is_empty())
                .into_iter()
                .collect(),
            None => Vec::new(),
        },
    }
}

/// What a field is set to, checked: its text, the state its buttons are
/// on in, or the options picked, by their place in its list.
#[derive(Debug)]
enum Setting {
    Text(String),
    On(Option<String>),
    Picked(Vec<usize>, Option<String>),
}

/// Check each of `answers` against its field of `fields`: what is wrong
/// with the first that cannot be, or what to know of those that can, as
/// a value with letters Helvetica lacks.
pub fn check(fields: &[FormField], answers: &[(String, Answer)]) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    for (name, answer) in answers {
        let field = find(fields, name)?;
        if let Setting::Text(t) = setting(field, answer)?
            && !drawable(&t)
        {
            warnings.push(format!(
                "{name:?}: Helvetica lacks some of its letters; they show as ? here, and other readers are asked to draw them"
            ));
        }
    }
    Ok(warnings)
}

/// Whether text a field is filled with can be drawn in Helvetica: its
/// line breaks are where its lines end, not letters.
fn drawable(text: &str) -> bool {
    text.lines().all(sign::settable)
}

/// The field named `name`, or what is wrong.
fn find<'a>(fields: &'a [FormField], name: &str) -> Result<&'a FormField, String> {
    fields.iter().find(|f| f.name == name).ok_or_else(|| {
        let some: Vec<String> = fields
            .iter()
            .take(12)
            .map(|f| format!("{:?}", f.name))
            .collect();
        match some.is_empty() {
            true => format!("no field named {name:?}: the PDF has no form fields"),
            false => format!("no field named {name:?}: there are {}", some.join(", ")),
        }
    })
}

/// What `answer` sets `field` to, or why it cannot.
fn setting(field: &FormField, answer: &Answer) -> Result<Setting, String> {
    let name = &field.name;
    if field.read_only {
        return Err(format!("{name:?} is read-only"));
    }
    let listed = |all: Vec<String>| {
        all.iter()
            .map(|o| format!("{o:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (&field.kind, answer) {
        (Kind::Signature, _) => Err(format!(
            "{name:?} is a signature's field: put a signature mark in it, `field` {name:?}"
        )),
        (Kind::Button, _) => Err(format!("{name:?} is a button: it holds nothing")),
        (
            Kind::Text {
                multiline, max_len, ..
            },
            Answer::Text(t),
        ) => {
            if !multiline && t.contains('\n') {
                return Err(format!("{name:?} takes one line"));
            }
            if let Some(max) = max_len
                && t.chars().count() > *max
            {
                return Err(format!("{name:?} takes at most {max} letters"));
            }
            Ok(Setting::Text(t.clone()))
        }
        (Kind::Text { .. }, _) => Err(format!("{name:?} takes text")),
        (Kind::Check | Kind::Radio, Answer::On(false)) => Ok(Setting::On(None)),
        (Kind::Check, Answer::On(true)) => {
            let on = field.widgets.first().and_then(|w| w.on.clone());
            Ok(Setting::On(Some(on.unwrap_or_else(|| "Yes".into()))))
        }
        (Kind::Check | Kind::Radio, Answer::Text(t)) => {
            let off = t.is_empty() || t == "Off";
            if off {
                return Ok(Setting::On(None));
            }
            let widget = field
                .widgets
                .iter()
                .find(|w| w.export.as_deref() == Some(t));
            match widget.and_then(|w| w.on.clone()) {
                Some(on) => Ok(Setting::On(Some(on))),
                None => Err(format!(
                    "{name:?} has no option {t:?}: it has {}",
                    listed(field.export_values())
                )),
            }
        }
        (Kind::Radio, Answer::On(true)) => Err(format!(
            "say which of {name:?}'s options: {}",
            listed(field.export_values())
        )),
        (Kind::Check | Kind::Radio, Answer::Many(_)) => Err(format!(
            "{name:?} takes one of {}",
            listed(field.export_values())
        )),
        (
            Kind::Choice {
                editable, multi, ..
            },
            answer,
        ) => {
            let picks: Vec<&String> = match answer {
                Answer::Text(t) if t.is_empty() => Vec::new(),
                Answer::Text(t) => vec![t],
                Answer::Many(many) if *multi => many.iter().collect(),
                Answer::Many(many) if many.len() <= 1 => many.iter().collect(),
                Answer::Many(_) => return Err(format!("{name:?} takes one option")),
                Answer::On(_) => return Err(format!("{name:?} takes an option")),
            };
            let mut picked = Vec::new();
            for p in &picks {
                let at = field
                    .options
                    .iter()
                    .position(|o| &o.value == *p)
                    .or_else(|| field.options.iter().position(|o| &o.label == *p));
                match at {
                    Some(i) if !picked.contains(&i) => picked.push(i),
                    Some(_) => {}
                    None if *editable => {
                        return Ok(Setting::Picked(Vec::new(), Some((*p).clone())));
                    }
                    None => {
                        let all = field.options.iter().map(|o| o.label.clone()).collect();
                        return Err(format!(
                            "{name:?} has no option {p:?}: it has {}",
                            listed(all)
                        ));
                    }
                }
            }
            picked.sort_unstable();
            Ok(Setting::Picked(picked, None))
        }
    }
}

/// Fill `answers` into `update`, each field's value and the look of each
/// of its widgets; the last answer for a field is the one it keeps.
/// Nothing is written if any cannot be.
pub(crate) fn fill(
    update: &mut IncrementalDocument,
    answers: &[(String, Answer)],
) -> anyhow::Result<()> {
    if answers.is_empty() {
        return Ok(());
    }
    let fields = read_doc(update.get_prev_documents());
    let mut settings: Vec<(&FormField, Setting)> = Vec::new();
    for (name, answer) in answers {
        let field = find(&fields, name).map_err(anyhow::Error::msg)?;
        let set = setting(field, answer).map_err(anyhow::Error::msg)?;
        settings.retain(|(f, _)| f.id != field.id);
        settings.push((field, set));
    }
    let mut writer = Writer::new(update);
    let mut undrawn = false;
    for (field, set) in settings {
        undrawn |= writer.write(field, &set)?;
    }
    writer.finish(undrawn)
}

/// What fills a form, in its update: Helvetica, added once, if text is
/// drawn.
struct Writer<'a> {
    update: &'a mut IncrementalDocument,
    font: Option<ObjectId>,
}

impl<'a> Writer<'a> {
    fn new(update: &'a mut IncrementalDocument) -> Self {
        Writer { update, font: None }
    }

    /// The object `id`, to change, in the update.
    fn dict(&mut self, id: ObjectId) -> anyhow::Result<&mut Dictionary> {
        self.update.opt_clone_object_to_new_document(id)?;
        Ok(self.update.new_document.get_object_mut(id)?.as_dict_mut()?)
    }

    fn font(&mut self) -> ObjectId {
        *self.font.get_or_insert_with(|| {
            self.update.new_document.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Helvetica",
                "Encoding" => "WinAnsiEncoding",
            })
        })
    }

    /// Write `set` into `field`; whether some of its letters cannot be
    /// drawn.
    fn write(&mut self, field: &FormField, set: &Setting) -> anyhow::Result<bool> {
        let prev = self.update.get_prev_documents();
        let field_dict = prev.get_dictionary(field.id)?.clone();
        let style = Style::of(prev, &field_dict);
        match set {
            Setting::Text(t) => {
                let d = self.dict(field.id)?;
                d.set("V", lopdf::text_string(t));
                d.remove(b"RV");
                for w in &field.widgets {
                    let lines = Lines::Text(t);
                    self.draw(field, w, &style, &lines)?;
                }
                Ok(!drawable(t))
            }
            Setting::On(on) => {
                let state = on.clone().unwrap_or_else(|| "Off".into());
                self.dict(field.id)?
                    .set("V", Object::Name(state.clone().into_bytes()));
                for w in &field.widgets {
                    let own = w.on.as_deref().unwrap_or("Yes");
                    let lit = on.as_deref() == Some(own);
                    self.toggle(w, own, lit, matches!(field.kind, Kind::Radio), &style)?;
                }
                Ok(false)
            }
            Setting::Picked(picked, typed) => {
                let values: Vec<Object> = picked
                    .iter()
                    .map(|&i| lopdf::text_string(&field.options[i].value))
                    .chain(typed.iter().map(|t| lopdf::text_string(t)))
                    .collect();
                let d = self.dict(field.id)?;
                match <[Object; 1]>::try_from(values) {
                    Ok([one]) => d.set("V", one),
                    Err(values) if values.is_empty() => _ = d.remove(b"V"),
                    Err(values) => d.set("V", values),
                }
                let indices: Vec<Object> =
                    picked.iter().map(|&i| Object::Integer(i as i64)).collect();
                match indices.is_empty() {
                    true => _ = d.remove(b"I"),
                    false => d.set("I", indices),
                }
                let shown = match typed {
                    Some(t) => t.clone(),
                    None => picked
                        .first()
                        .map_or(String::new(), |&i| field.options[i].label.clone()),
                };
                let lines = match field.kind {
                    Kind::Choice { combo: false, .. } => Lines::List(&field.options, picked),
                    _ => Lines::Text(&shown),
                };
                for w in &field.widgets {
                    self.draw(field, w, &style, &lines)?;
                }
                Ok(!drawable(&shown))
            }
        }
    }

    /// Draw widget `w` of `field` showing `lines`, as its normal look.
    fn draw(
        &mut self,
        field: &FormField,
        w: &Widget,
        style: &Style,
        lines: &Lines,
    ) -> anyhow::Result<()> {
        let prev = self.update.get_prev_documents();
        let widget = prev.get_dictionary(w.id)?.clone();
        let (width, height, matrix) = frame(prev, &widget);
        let widget_style = Style::of(prev, &widget).or(style);
        let mut ops = widget_style.back(width, height);
        ops.extend(b"/Tx BMC q ");
        ops.extend(format!("1 1 {} re W n ", sign::numbers(&[width - 2., height - 2.])).bytes());
        match lines {
            Lines::Text(t) => text_ops(&mut ops, field, &widget_style, t, width, height),
            Lines::List(options, picked) => {
                list_ops(&mut ops, &widget_style, options, picked, width, height)
            }
        }
        ops.extend(b"Q EMC\n");
        let font = self.font();
        let look =
            self.update
                .new_document
                .add_object(appearance(width, height, matrix, ops, Some(font)));
        let d = self.dict(w.id)?;
        d.set("AP", dictionary! { "N" => Object::Reference(look) });
        Ok(())
    }

    /// Turn a check box's or radio button's widget `w` on, `lit`, or off;
    /// drawn first if it has no looks of its own.
    fn toggle(
        &mut self,
        w: &Widget,
        on: &str,
        lit: bool,
        round: bool,
        style: &Style,
    ) -> anyhow::Result<()> {
        let prev = self.update.get_prev_documents();
        let widget = prev.get_dictionary(w.id)?.clone();
        let has_looks = states(prev, &widget).is_some_and(|n| n.has(on.as_bytes()));
        let looks = match has_looks {
            true => None,
            false => {
                let (width, height, matrix) = frame(prev, &widget);
                let style = Style::of(prev, &widget).or(style);
                let off = style.back(width, height);
                let mut lit_ops = off.clone();
                let s = width.min(height);
                let (x, y) = ((width - s) / 2., (height - s) / 2.);
                let mark: &str = match round {
                    true => {
                        "0.5 0.82 m 0.68 0.82 0.82 0.68 0.82 0.5 c 0.82 0.32 0.68 0.18 0.5 0.18 c \
                             0.32 0.18 0.18 0.32 0.18 0.5 c 0.18 0.68 0.32 0.82 0.5 0.82 c f"
                    }
                    false => "0.12 w 1 J 1 j 0.15 0.5 m 0.4 0.22 l 0.85 0.82 l S",
                };
                lit_ops.extend(
                    format!(
                        "q {} cm {} {mark} Q\n",
                        sign::numbers(&[s, 0., 0., s, x, y]),
                        style.colour
                    )
                    .bytes(),
                );
                let doc = &mut self.update.new_document;
                let off = doc.add_object(appearance(width, height, matrix, off, None));
                let lit_look = doc.add_object(appearance(width, height, matrix, lit_ops, None));
                let mut n = Dictionary::new();
                n.set(on, Object::Reference(lit_look));
                n.set("Off", Object::Reference(off));
                Some(n)
            }
        };
        let d = self.dict(w.id)?;
        if let Some(n) = looks {
            d.set("AP", dictionary! { "N" => n });
        }
        let state = if lit { on } else { "Off" };
        d.set("AS", Object::Name(state.as_bytes().to_vec()));
        Ok(())
    }

    /// Done: other readers asked to draw the fields again, if some of
    /// their letters cannot be drawn here; the XFA form taken away, which
    /// readers that read it would show in place of the fields.
    fn finish(self, undrawn: bool) -> anyhow::Result<()> {
        let prev = self.update.get_prev_documents();
        let root = prev.trailer.get(b"Root")?.as_reference()?;
        let Ok(acroform) = prev.get_dictionary(root)?.get(b"AcroForm") else {
            return Ok(());
        };
        let xfa = prev
            .dereference(acroform)
            .ok()
            .and_then(|(_, a)| a.as_dict().ok())
            .is_some_and(|a| a.has(b"XFA"));
        if !undrawn && !xfa {
            return Ok(());
        }
        let change = |d: &mut Dictionary| {
            if undrawn {
                d.set("NeedAppearances", true);
            }
            d.remove(b"XFA");
        };
        match acroform {
            Object::Reference(id) => {
                let id = *id;
                self.update.opt_clone_object_to_new_document(id)?;
                change(self.update.new_document.get_object_mut(id)?.as_dict_mut()?);
            }
            Object::Dictionary(d) => {
                let mut d = d.clone();
                change(&mut d);
                self.update.opt_clone_object_to_new_document(root)?;
                let catalog = self
                    .update
                    .new_document
                    .get_object_mut(root)?
                    .as_dict_mut()?;
                catalog.set("AcroForm", Object::Dictionary(d));
            }
            _ => bail!("the form is not a dictionary"),
        }
        Ok(())
    }
}

/// What a widget shows: text, or a list's options, those picked lit.
enum Lines<'a> {
    Text(&'a str),
    List(&'a [Opt], &'a [usize]),
}

/// A widget's box in its own space, `width` by `height`, and the matrix
/// that turns its look as `/MK /R` turns it.
fn frame(doc: &Document, widget: &Dictionary) -> (f32, f32, Option<[f32; 6]>) {
    let number = |n: &Object| doc.dereference(n).ok()?.1.as_float().ok();
    let rect: Vec<f32> = widget
        .get(b"Rect")
        .ok()
        .and_then(|r| doc.dereference(r).ok())
        .and_then(|(_, r)| r.as_array().ok())
        .map(|r| r.iter().filter_map(number).collect())
        .unwrap_or_default();
    let (w, h) = match rect[..] {
        [x0, y0, x1, y1] => ((x1 - x0).abs(), (y1 - y0).abs()),
        _ => (0., 0.),
    };
    let turn = widget
        .get(b"MK")
        .ok()
        .and_then(|mk| doc.dereference(mk).ok())
        .and_then(|(_, mk)| mk.as_dict().ok())
        .and_then(|mk| mk.get(b"R").ok())
        .and_then(|r| doc.dereference(r).ok())
        .and_then(|(_, r)| r.as_i64().ok())
        .unwrap_or(0)
        .rem_euclid(360);
    match turn {
        90 => (h, w, Some([0., 1., -1., 0., w, 0.])),
        180 => (w, h, Some([-1., 0., 0., -1., w, h])),
        270 => (h, w, Some([0., -1., 1., 0., 0., h])),
        _ => (w, h, None),
    }
}

/// A look: a form `width` by `height` drawn by `ops`, with Helvetica as
/// `/OhpHelv` if `font` is given.
fn appearance(
    width: f32,
    height: f32,
    matrix: Option<[f32; 6]>,
    ops: Vec<u8>,
    font: Option<ObjectId>,
) -> Stream {
    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => vec![0.into(), 0.into(), Object::Real(width), Object::Real(height)],
    };
    if let Some(m) = matrix {
        dict.set(
            "Matrix",
            m.iter().map(|&n| Object::Real(n)).collect::<Vec<_>>(),
        );
    }
    if let Some(font) = font {
        dict.set(
            "Resources",
            dictionary! { "Font" => dictionary! { "OhpHelv" => Object::Reference(font) } },
        );
    }
    let mut stream = Stream::new(dict, ops);
    let _ = stream.compress();
    stream
}

/// How a field's text is set, as its `/DA` says, and the box around it,
/// as its `/MK` and `/BS` say.
#[derive(Clone, Debug, Default)]
struct Style {
    /// Points; 0 to fit the box.
    size: Option<f32>,
    /// The operator that sets the colour, as `0 0 1 rg`.
    colour: String,
    /// 0 left, 1 centred, 2 right.
    quadding: Option<i64>,
    back: Option<String>,
    border: Option<String>,
    border_width: Option<f32>,
    password: bool,
}

impl Style {
    /// The style `d` gives, a field or a widget, as it or the fields
    /// above it, or the form, say.
    fn of(doc: &Document, d: &Dictionary) -> Style {
        let da = inherited(doc, d, b"DA").or_else(|| acroform_key(doc, b"DA"));
        let da = da
            .and_then(|d| d.as_str().ok())
            .map(|d| String::from_utf8_lossy(d).into_owned());
        let (size, colour) = da.as_deref().map(parse_da).unwrap_or((None, String::new()));
        let quadding = inherited(doc, d, b"Q")
            .or_else(|| acroform_key(doc, b"Q"))
            .and_then(|q| q.as_i64().ok());
        let mk = d
            .get(b"MK")
            .ok()
            .and_then(|mk| doc.dereference(mk).ok())
            .and_then(|(_, mk)| mk.as_dict().ok());
        let colour_of = |key: &[u8], fill: bool| {
            let c: Vec<f32> = mk?
                .get(key)
                .ok()?
                .as_array()
                .ok()?
                .iter()
                .filter_map(|n| n.as_float().ok())
                .collect();
            let op = match (c.len(), fill) {
                (1, true) => "g",
                (1, false) => "G",
                (3, true) => "rg",
                (3, false) => "RG",
                (4, true) => "k",
                (4, false) => "K",
                _ => return None,
            };
            Some(format!("{} {op}", sign::numbers(&c)))
        };
        let border_width = d
            .get(b"BS")
            .ok()
            .and_then(|bs| doc.dereference(bs).ok())
            .and_then(|(_, bs)| bs.as_dict().ok())
            .and_then(|bs| bs.get(b"W").ok())
            .and_then(|w| w.as_float().ok());
        let flags = inherited(doc, d, b"Ff")
            .and_then(|f| f.as_i64().ok())
            .unwrap_or(0);
        Style {
            size,
            colour,
            quadding,
            back: colour_of(b"BG", true),
            border: colour_of(b"BC", false),
            border_width,
            password: flags & PASSWORD != 0,
        }
    }

    /// This, what it does not say taken from `field`.
    fn or(self, field: &Style) -> Style {
        Style {
            size: self.size.or(field.size),
            colour: match self.colour.is_empty() {
                true => field.colour.clone(),
                false => self.colour,
            },
            quadding: self.quadding.or(field.quadding),
            back: self.back.or_else(|| field.back.clone()),
            border: self.border.or_else(|| field.border.clone()),
            border_width: self.border_width.or(field.border_width),
            password: self.password || field.password,
        }
    }

    /// The colour text is set in: black, unless asked.
    fn colour(&self) -> &str {
        if self.colour.is_empty() {
            "0 g"
        } else {
            &self.colour
        }
    }

    /// The box's background and border, drawn first.
    fn back(&self, width: f32, height: f32) -> Vec<u8> {
        let mut ops = Vec::new();
        if let Some(back) = &self.back {
            ops.extend(
                format!("q {back} 0 0 {} re f Q\n", sign::numbers(&[width, height])).bytes(),
            );
        }
        if let Some(border) = &self.border {
            let bw = self.border_width.unwrap_or(1.);
            if bw > 0. {
                let half = bw / 2.;
                let r = sign::numbers(&[half, half, width - bw, height - bw]);
                ops.extend(format!("q {border} {} w {r} re S Q\n", sign::numbers(&[bw])).bytes());
            }
        }
        ops
    }
}

/// The form's own `key`, as `/DA`.
fn acroform_key<'a>(doc: &'a Document, key: &[u8]) -> Option<&'a Object> {
    let acroform = doc.catalog().ok()?.get(b"AcroForm").ok()?;
    let acroform = doc.dereference(acroform).ok()?.1.as_dict().ok()?;
    doc.dereference(acroform.get(key).ok()?)
        .ok()
        .map(|(_, v)| v)
}

/// A `/DA` string's size, and the operator that sets its colour.
fn parse_da(da: &str) -> (Option<f32>, String) {
    let words: Vec<&str> = da.split_whitespace().collect();
    let mut size = None;
    let mut colour = String::new();
    for (i, w) in words.iter().enumerate() {
        let operands = |n: usize| (i >= n).then(|| words[i - n..i].join(" "));
        match *w {
            "Tf" => {
                size = words
                    .get(i.wrapping_sub(1))
                    .and_then(|s| s.parse::<f32>().ok())
            }
            "g" => colour = operands(1).map(|o| format!("{o} g")).unwrap_or_default(),
            "rg" => colour = operands(3).map(|o| format!("{o} rg")).unwrap_or_default(),
            "k" => colour = operands(4).map(|o| format!("{o} k")).unwrap_or_default(),
            _ => {}
        }
    }
    (size, colour)
}

/// Room left inside a box's edge, in points.
const PAD: f32 = 2.;
/// The largest text fitted to a box is set, and the smallest.
const MAX_FIT: f32 = 12.;
const MIN_SIZE: f32 = 4.;
/// Lines are this many times their size apart.
const LEADING: f32 = 1.15;
/// Helvetica's capitals stand this high, of its size, and the lowest
/// letters reach this far below the baseline.
const CAP: f32 = 0.718;
const DESCENT: f32 = 0.207;

/// The text `t` of `field`, set in its box, `width` by `height`.
fn text_ops(ops: &mut Vec<u8>, field: &FormField, style: &Style, t: &str, width: f32, height: f32) {
    let t: String = match style.password {
        true => "*".repeat(t.chars().count()),
        false => t.to_string(),
    };
    let colour = style.colour();
    let asked = style.size.filter(|&s| s > 0.);
    let (multiline, comb, max_len) = match field.kind {
        Kind::Text {
            multiline,
            comb,
            max_len,
        } => (multiline, comb, max_len),
        _ => (false, false, None),
    };
    if comb && let Some(cells) = max_len {
        let cell = width / cells as f32;
        let size = asked
            .unwrap_or(((height - 2. * PAD) / (CAP + DESCENT)).min(MAX_FIT))
            .max(MIN_SIZE);
        let y = (height - CAP * size) / 2.;
        for (i, c) in t.chars().take(cells).enumerate() {
            let s = c.to_string();
            let x = cell * i as f32 + (cell - helvetica_width(&s) * size) / 2.;
            show(ops, &s, size, colour, x, y);
        }
        return;
    }
    let room = width - 2. * PAD;
    if multiline {
        let mut size = asked.unwrap_or(MAX_FIT);
        let mut lines = wrap(&t, room / size);
        while asked.is_none()
            && size > MIN_SIZE
            && lines.len() as f32 * LEADING * size > height - 2. * PAD
        {
            size = (size - 0.5).max(MIN_SIZE);
            lines = wrap(&t, room / size);
        }
        let mut y = height - PAD - CAP * size;
        for line in lines {
            let x = placed(style, line.as_str(), size, width);
            show(ops, &line, size, colour, x, y);
            y -= LEADING * size;
        }
        return;
    }
    let size = asked.unwrap_or_else(|| {
        let tall = ((height - 2. * PAD) / (CAP + DESCENT + 0.1)).min(MAX_FIT);
        let wide = room / helvetica_width(&t).max(0.01);
        tall.min(wide).max(MIN_SIZE)
    });
    let y = (height - CAP * size) / 2.;
    let x = placed(style, &t, size, width);
    show(ops, &t, size, colour, x, y);
}

/// Where a line `t` at `size` starts across a box `width` wide, as the
/// field's quadding places it.
fn placed(style: &Style, t: &str, size: f32, width: f32) -> f32 {
    let w = helvetica_width(t) * size;
    match style.quadding {
        Some(1) => (width - w) / 2.,
        Some(2) => width - PAD - w,
        _ => PAD,
    }
}

/// Set `t` at `size` in `colour`, its baseline's start at `(x, y)`.
fn show(ops: &mut Vec<u8>, t: &str, size: f32, colour: &str, x: f32, y: f32) {
    ops.extend(
        format!(
            "BT /OhpHelv {} Tf {colour} {} Td ",
            sign::numbers(&[size]),
            sign::numbers(&[x, y])
        )
        .bytes(),
    );
    ops.extend_from_slice(&sign::pdf_string(t));
    ops.extend(b" Tj ET\n");
}

/// A list's options, one a line from its top, those picked lit.
fn list_ops(
    ops: &mut Vec<u8>,
    style: &Style,
    options: &[Opt],
    picked: &[usize],
    width: f32,
    height: f32,
) {
    let size = style.size.filter(|&s| s > 0.).unwrap_or(MAX_FIT);
    let line = LEADING * size;
    let mut top = height - PAD;
    for (i, o) in options.iter().enumerate() {
        if top - line < 0. {
            break;
        }
        if picked.contains(&i) {
            let r = sign::numbers(&[1., top - line, width - 2., line]);
            ops.extend(format!("q 0.6 0.75 0.85 rg {r} re f Q\n").bytes());
        }
        show(
            ops,
            &o.label,
            size,
            style.colour(),
            PAD,
            top - line + DESCENT * size + (line - size) / 2.,
        );
        top -= line;
    }
}

/// `t` cut into lines at most `room` ems wide, at spaces where it can be
/// and its own line breaks.
fn wrap(t: &str, room: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in t.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let tried = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if helvetica_width(&tried) <= room || line.is_empty() {
                line = tried;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        lines.push(line);
    }
    lines
}

/// How wide `t` is set in Helvetica, in ems.
pub(crate) fn helvetica_width(t: &str) -> f32 {
    t.chars()
        .map(|c| f32::from(helvetica_advance(c)) / 1000.)
        .sum()
}

/// A letter's advance in Helvetica, in thousandths of an em, as its
/// metrics give them; a letter not among them as wide as an `n`.
fn helvetica_advance(c: char) -> u16 {
    const ASCII: [u16; 95] = [
        278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278,
        278, // space../
        556, 556, 556, 556, 556, 556, 556, 556, 556, 556, // 0-9
        278, 278, 584, 584, 584, 556, 1015, // :..@
        667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, // A-M
        722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, // N-Z
        278, 278, 278, 469, 556, 333, // [..`
        556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, // a-m
        556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, // n-z
        334, 260, 334, 584, // {..~
    ];
    match c {
        ' '..='~' => ASCII[c as usize - 32],
        _ => 556,
    }
}

#[cfg(test)]
#[path = "tests/form.rs"]
mod tests;
