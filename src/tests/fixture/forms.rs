//! Forms for tests: one with a field of every kind, and one printed, with
//! no fields, only blanks to fill.

use super::{FRAME, text, with};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};

fn rect(r: [f32; 4]) -> Object {
    r.iter()
        .map(|&n| Object::Real(n))
        .collect::<Vec<_>>()
        .into()
}

/// A check box's or radio button's look for state `on`, and for Off.
fn looks(doc: &mut Document, on: &str) -> Dictionary {
    let mut states = Dictionary::new();
    for (state, ops) in [(on, &b"0 g 2 2 10 10 re f"[..]), ("Off", b"")] {
        let form = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 14.into(), 14.into()],
        };
        let id = doc.add_object(Stream::new(form, ops.to_vec()));
        states.set(state, Object::Reference(id));
    }
    dictionary! { "N" => states }
}

/// A one-page PDF with a field of every kind, at these boxes, PDF's y up:
///
/// - `name`, text, auto-sized; `zip`, five comb cells; `notes`, many lines
/// - `agree`, a check box, its on state `Yes`
/// - `role`, two radio buttons, `student` and `staff`
/// - `country`, a drop-down of Canada, USA and Mexico, as `MX`
/// - `toppings`, a list of Ham, Cheese and Olives, more than one picked
/// - `id`, text, read-only; `sig`, a signature's
/// - `applicant.first`, text under a field with no widget of its own
pub fn form() -> Vec<u8> {
    let mut doc = Document::load_mem(&super::pdf(1)).unwrap();
    let page = *doc.get_pages().get(&1).unwrap();
    let helv = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let widget = |r: [f32; 4]| {
        dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "Rect" => rect(r),
            "P" => Object::Reference(page),
        }
    };
    let (mut fields, mut annots) = (Vec::new(), Vec::new());
    let mut d = widget([100., 200., 300., 220.]);
    d.set("FT", "Tx");
    add_field(&mut doc, (&mut fields, &mut annots), "name", d);
    let mut d = widget([100., 170., 200., 190.]);
    d.set("FT", "Tx");
    d.set("Ff", 1 << 24);
    d.set("MaxLen", 5);
    add_field(&mut doc, (&mut fields, &mut annots), "zip", d);
    let mut d = widget([320., 150., 440., 220.]);
    d.set("FT", "Tx");
    d.set("Ff", 1 << 12);
    d.set("DA", Object::string_literal("/Helv 10 Tf 0 0 1 rg"));
    add_field(&mut doc, (&mut fields, &mut annots), "notes", d);
    let mut d = widget([100., 140., 114., 154.]);
    d.set("FT", "Btn");
    d.set("V", "Off");
    d.set("AS", "Off");
    d.set("AP", looks(&mut doc, "Yes"));
    add_field(&mut doc, (&mut fields, &mut annots), "agree", d);
    // The radio group: a field, its buttons widgets under it.
    let group = doc.add_object(dictionary! {
        "FT" => "Btn", "Ff" => 1 << 15, "T" => Object::string_literal("role"), "V" => "Off",
    });
    let mut kids = Vec::new();
    for (state, x) in [("student", 100.), ("staff", 150.)] {
        let mut d = widget([x, 110., x + 12., 122.]);
        d.set("Parent", Object::Reference(group));
        d.set("AS", "Off");
        d.set("AP", looks(&mut doc, state));
        let id = doc.add_object(d);
        kids.push(Object::Reference(id));
        annots.push(Object::Reference(id));
    }
    doc.get_object_mut(group)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Kids", kids);
    fields.push(Object::Reference(group));
    let mut d = widget([200., 110., 300., 128.]);
    d.set("FT", "Ch");
    d.set("Ff", 1 << 17);
    d.set(
        "Opt",
        vec![
            Object::string_literal("Canada"),
            Object::string_literal("USA"),
            vec![
                Object::string_literal("MX"),
                Object::string_literal("Mexico"),
            ]
            .into(),
        ],
    );
    d.set("V", Object::string_literal("Canada"));
    add_field(&mut doc, (&mut fields, &mut annots), "country", d);
    let mut d = widget([320., 60., 440., 120.]);
    d.set("FT", "Ch");
    d.set("Ff", 1 << 21);
    d.set(
        "Opt",
        vec![
            Object::string_literal("Ham"),
            Object::string_literal("Cheese"),
            Object::string_literal("Olives"),
        ],
    );
    add_field(&mut doc, (&mut fields, &mut annots), "toppings", d);
    let mut d = widget([100., 60., 200., 78.]);
    d.set("FT", "Tx");
    d.set("Ff", 1);
    d.set("V", Object::string_literal("A-1"));
    add_field(&mut doc, (&mut fields, &mut annots), "id", d);
    let mut d = widget([100., 20., 300., 50.]);
    d.set("FT", "Sig");
    add_field(&mut doc, (&mut fields, &mut annots), "sig", d);
    let applicant = doc.add_object(dictionary! { "T" => Object::string_literal("applicant") });
    let mut d = widget([220., 60., 300., 78.]);
    d.set("FT", "Tx");
    d.set("T", Object::string_literal("first"));
    d.set("Parent", Object::Reference(applicant));
    let first = doc.add_object(d);
    annots.push(Object::Reference(first));
    doc.get_object_mut(applicant)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Kids", vec![Object::Reference(first)]);
    fields.push(Object::Reference(applicant));
    let acroform = doc.add_object(dictionary! {
        "Fields" => fields,
        "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
        "DR" => dictionary! { "Font" => dictionary! { "Helv" => Object::Reference(helv) } },
    });
    doc.catalog_mut()
        .unwrap()
        .set("AcroForm", Object::Reference(acroform));
    doc.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Annots", annots);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// Add the field `d`, named `name`, to the form's `fields`, and as a
/// widget to the page's `annots`.
fn add_field(
    doc: &mut Document,
    (fields, annots): (&mut Vec<Object>, &mut Vec<Object>),
    name: &str,
    mut d: Dictionary,
) {
    d.set("T", Object::string_literal(name));
    let id = Object::Reference(doc.add_object(d));
    fields.push(id.clone());
    annots.push(id);
}

/// A one-page PDF of a printed form, in PDF's points, y up: a name to
/// write on underscores, a box to tick, and a date on a line.
pub fn printed() -> Vec<u8> {
    with(&[printed_page()])
}

/// Two pages, each the printed form `printed` is.
pub fn printed_twice() -> Vec<u8> {
    with(&[printed_page(), printed_page()])
}

/// The content of `printed`'s page.
fn printed_page() -> String {
    let (_, h) = FRAME;
    let mut content = text(40., h - 60., 11., "Name:");
    content.push_str(&text(75., h - 60., 11., "____________________"));
    content.push_str(&text(62., h - 100., 11., "I agree"));
    content.push_str(&format!("0 G 1 w 48 {} 10 10 re S\n", h - 101.));
    content.push_str(&text(40., h - 140., 11., "Date"));
    content.push_str(&format!("0 G 1 w 75 {y} m 200 {y} l S\n", y = h - 141.));
    content
}

/// A one-page PDF with one check box field, `pick`, of three boxes in a
/// row, each on in a state of its own, `1`, `2` and `3`, as forms make
/// boxes of which one is ticked.
pub fn ticks() -> Vec<u8> {
    let mut doc = Document::load_mem(&super::pdf(1)).unwrap();
    let page = *doc.get_pages().get(&1).unwrap();
    let field = doc.add_object(dictionary! {
        "FT" => "Btn", "T" => Object::string_literal("pick"), "V" => "Off",
    });
    let mut kids = Vec::new();
    for (state, x) in [("1", 100.), ("2", 150.), ("3", 200.)] {
        let mut d = dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "Rect" => rect([x, 110., x + 12., 122.]),
            "P" => Object::Reference(page), "Parent" => Object::Reference(field), "AS" => "Off",
        };
        d.set("AP", looks(&mut doc, state));
        kids.push(Object::Reference(doc.add_object(d)));
    }
    doc.get_object_mut(field)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Kids", kids.clone());
    let acroform = doc.add_object(dictionary! { "Fields" => vec![Object::Reference(field)] });
    doc.catalog_mut()
        .unwrap()
        .set("AcroForm", Object::Reference(acroform));
    doc.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Annots", kids);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}
