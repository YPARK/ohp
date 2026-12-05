//! A PDF's form read, every kind of field in it, and filled in: each
//! value checked against the field before anything is written, then
//! written as an incremental update, each widget drawn afresh.

use super::*;
use crate::fixture;
use crate::sign::{self, Original};
use lopdf::{Dictionary, Document, Object};
use std::sync::Arc;

/// The page's height, as fields are shown from its top.
const H: f32 = fixture::FRAME.1;

fn form() -> Vec<u8> {
    fixture::form()
}

fn named<'a>(fields: &'a [FormField], name: &str) -> &'a FormField {
    fields.iter().find(|f| f.name == name).unwrap()
}

fn text(s: &str) -> Answer {
    Answer::Text(s.into())
}

/// `pdf` filled with `answers`, as a stamp of no marks writes it.
fn filled(pdf: &[u8], answers: &[(&str, Answer)]) -> Vec<u8> {
    let answers: Vec<(String, Answer)> = answers
        .iter()
        .map(|(n, a)| ((*n).to_string(), a.clone()))
        .collect();
    sign::stamp(&Original::read(pdf).unwrap(), &[], &answers, None).unwrap()
}

/// The field `name` of the PDF `pdf`, its dictionary as the last update
/// has it.
fn field_dict(pdf: &[u8], name: &str) -> Dictionary {
    let doc = Document::load_mem(pdf).unwrap();
    let id = named(&read_doc(&doc), name).id;
    doc.get_dictionary(id).unwrap().clone()
}

/// The content of the normal look of widget `widget` of field `name`.
fn look(pdf: &[u8], name: &str, widget: usize) -> String {
    let doc = Document::load_mem(pdf).unwrap();
    let id = named(&read_doc(&doc), name).widgets[widget].id;
    let widget = doc.get_dictionary(id).unwrap();
    let ap = widget.get(b"AP").unwrap();
    let n = doc
        .dereference(ap)
        .unwrap()
        .1
        .as_dict()
        .unwrap()
        .get(b"N")
        .unwrap();
    // A button's looks, one for each state: the one it is in.
    let n = match doc.dereference(n).unwrap().1 {
        Object::Dictionary(states) => states
            .get(widget.get(b"AS").unwrap().as_name().unwrap())
            .unwrap(),
        _ => n,
    };
    let stream = doc.dereference(n).unwrap().1.as_stream().unwrap();
    String::from_utf8_lossy(
        &stream
            .decompressed_content()
            .unwrap_or(stream.content.clone()),
    )
    .into_owned()
}

#[test]
fn every_kind_of_field_is_read_with_its_value_options_and_box() {
    let fields = read(&Original::read(&form()).unwrap());
    let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "name",
            "zip",
            "notes",
            "agree",
            "role",
            "country",
            "toppings",
            "id",
            "sig",
            "applicant.first"
        ]
    );
    let name = named(&fields, "name");
    assert_eq!(
        name.kind,
        Kind::Text {
            multiline: false,
            comb: false,
            max_len: None
        }
    );
    assert_eq!(name.widgets[0].page, 0);
    // Shown from the page's top: 220 up is H - 220 down.
    let [x0, y0, x1, y1] = name.widgets[0].shown;
    assert!(
        (x0 - 100.).abs() < 0.01 && (y0 - (H - 220.)).abs() < 0.01,
        "{y0}"
    );
    assert!(
        (x1 - 300.).abs() < 0.01 && (y1 - (H - 200.)).abs() < 0.01,
        "{y1}"
    );
    assert!(name.value.is_empty());
    assert_eq!(
        named(&fields, "zip").kind,
        Kind::Text {
            multiline: false,
            comb: true,
            max_len: Some(5)
        }
    );
    assert!(matches!(
        named(&fields, "notes").kind,
        Kind::Text {
            multiline: true,
            ..
        }
    ));
    let agree = named(&fields, "agree");
    assert_eq!(agree.kind, Kind::Check);
    assert_eq!(agree.export_values(), ["Yes"]);
    assert!(agree.value.is_empty(), "Off is no value");
    let role = named(&fields, "role");
    assert_eq!(role.kind, Kind::Radio);
    assert_eq!(role.widgets.len(), 2);
    assert_eq!(role.export_values(), ["student", "staff"]);
    let country = named(&fields, "country");
    assert_eq!(
        country.kind,
        Kind::Choice {
            combo: true,
            editable: false,
            multi: false
        }
    );
    let options: Vec<(&str, &str)> = country
        .options
        .iter()
        .map(|o| (o.value.as_str(), o.label.as_str()))
        .collect();
    assert_eq!(
        options,
        [("Canada", "Canada"), ("USA", "USA"), ("MX", "Mexico")]
    );
    assert_eq!(country.value, ["Canada"]);
    assert_eq!(
        named(&fields, "toppings").kind,
        Kind::Choice {
            combo: false,
            editable: false,
            multi: true
        }
    );
    let id = named(&fields, "id");
    assert!(id.read_only);
    assert_eq!(id.value, ["A-1"]);
    assert_eq!(named(&fields, "sig").kind, Kind::Signature);
    assert_eq!(named(&fields, "applicant.first").widgets.len(), 1);
}

#[test]
fn text_is_filled_in_an_update_its_look_drawn_and_read_back() {
    let pdf = form();
    let out = filled(
        &pdf,
        &[
            ("name", text("Ada Lovelace")),
            ("applicant.first", text("Ada")),
        ],
    );
    assert!(out.starts_with(&pdf), "an incremental update");
    let fields = read_doc(&Document::load_mem(&out).unwrap());
    assert_eq!(named(&fields, "name").value, ["Ada Lovelace"]);
    assert_eq!(named(&fields, "applicant.first").value, ["Ada"]);
    let drawn = look(&out, "name", 0);
    assert!(drawn.contains("(Ada Lovelace) Tj"), "{drawn}");
    assert!(drawn.contains("/Tx BMC"), "{drawn}");
    // Still read, and drawn, as a PDF: the text is there to see.
    let doc = hayro::hayro_syntax::Pdf::new(Arc::new(out)).unwrap();
    assert_eq!(doc.pages().len(), 1);
}

#[test]
fn the_value_is_seen_where_the_field_is() {
    let pdf = form();
    let ink = |pdf: Vec<u8>| {
        let doc = hayro::hayro_syntax::Pdf::new(Arc::new(pdf)).unwrap();
        let pages = doc.pages();
        let image = crate::render::raster(
            &pages[0],
            &hayro::RenderCache::new(),
            &Default::default(),
            2.,
            2.,
        )
        .unwrap();
        // The field `name`, in pixels, two a point, from the top.
        let (y0, y1) = ((2. * (H - 220.)) as u32, (2. * (H - 200.)) as u32);
        (200..600)
            .flat_map(|x| (y0..y1).map(move |y| (x, y)))
            .filter(|&(x, y)| image.get_pixel(x, y)[0] < 100)
            .count()
    };
    let before = ink(pdf.clone());
    let after = ink(filled(&pdf, &[("name", text("Ada Lovelace"))]));
    assert!(after > before + 50, "{before} {after}");
}

#[test]
fn a_check_box_and_a_radio_button_are_switched_on_and_off() {
    let pdf = form();
    let out = filled(
        &pdf,
        &[("agree", Answer::On(true)), ("role", text("staff"))],
    );
    let agree = field_dict(&out, "agree");
    assert_eq!(agree.get(b"V").unwrap().as_name().unwrap(), b"Yes");
    assert_eq!(agree.get(b"AS").unwrap().as_name().unwrap(), b"Yes");
    let doc = Document::load_mem(&out).unwrap();
    let fields = read_doc(&doc);
    let role = named(&fields, "role");
    assert_eq!(role.value, ["staff"]);
    let states: Vec<Vec<u8>> = role
        .widgets
        .iter()
        .map(|w| {
            let d = doc.get_dictionary(w.id).unwrap();
            d.get(b"AS").unwrap().as_name().unwrap().to_vec()
        })
        .collect();
    assert_eq!(states, [b"Off".to_vec(), b"staff".to_vec()]);
    // And off again, from what was filled.
    let off = filled(&out, &[("agree", Answer::On(false))]);
    assert_eq!(
        field_dict(&off, "agree")
            .get(b"V")
            .unwrap()
            .as_name()
            .unwrap(),
        b"Off"
    );
    assert!(
        named(&read_doc(&Document::load_mem(&off).unwrap()), "agree")
            .value
            .is_empty()
    );
    // A check box's own option names its on state too.
    let named_on = filled(&pdf, &[("agree", text("Yes"))]);
    assert_eq!(
        field_dict(&named_on, "agree")
            .get(b"V")
            .unwrap()
            .as_name()
            .unwrap(),
        b"Yes"
    );
}

#[test]
fn choices_are_picked_by_value_or_by_label() {
    let pdf = form();
    let out = filled(
        &pdf,
        &[
            ("country", text("Mexico")),
            (
                "toppings",
                Answer::Many(vec!["Olives".into(), "Ham".into()]),
            ),
        ],
    );
    let fields = read_doc(&Document::load_mem(&out).unwrap());
    assert_eq!(named(&fields, "country").value, ["MX"]);
    // In the order the list gives them.
    assert_eq!(named(&fields, "toppings").value, ["Ham", "Olives"]);
    let toppings = field_dict(&out, "toppings");
    let picked: Vec<i64> = toppings
        .get(b"I")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_i64().unwrap())
        .collect();
    assert_eq!(picked, [0, 2]);
    assert!(look(&out, "country", 0).contains("(Mexico) Tj"));
}

#[test]
fn what_a_field_cannot_take_is_refused_and_nothing_written() {
    let fields = read(&Original::read(&form()).unwrap());
    let refused =
        |name: &str, answer: Answer| check(&fields, &[(name.to_string(), answer)]).unwrap_err();
    assert!(refused("nobody", text("x")).contains("no field named \"nobody\""));
    assert!(refused("id", text("B-2")).contains("read-only"));
    assert!(refused("sig", text("x")).contains("signature"));
    assert!(refused("zip", text("123456")).contains("5"));
    assert!(refused("name", text("two\nlines")).contains("one line"));
    let role = refused("role", text("manager"));
    assert!(role.contains("student") && role.contains("staff"), "{role}");
    assert!(refused("country", text("France")).contains("Canada"));
    assert!(refused("country", Answer::Many(vec!["USA".into(), "MX".into()])).contains("one"));
    assert!(refused("name", Answer::On(true)).contains("text"));
    // One refused, none written.
    let original = Original::read(&form()).unwrap();
    let answers = vec![
        ("name".to_string(), text("Ada")),
        ("id".to_string(), text("B-2")),
    ];
    assert!(sign::stamp(&original, &[], &answers, None).is_err());
}

#[test]
fn a_many_lined_field_wraps_and_a_comb_puts_a_letter_in_each_cell() {
    let pdf = form();
    let words = "the quick brown fox jumps over the lazy dog again and again";
    let out = filled(&pdf, &[("notes", text(words)), ("zip", text("V6T1Z"))]);
    let notes = look(&out, "notes", 0);
    assert!(notes.matches(" Tj").count() > 1, "wrapped: {notes}");
    // The colour asked for, and the size.
    assert!(
        notes.contains("0 0 1 rg") && notes.contains(" 10 Tf"),
        "{notes}"
    );
    let zip = look(&out, "zip", 0);
    assert_eq!(zip.matches(" Tj").count(), 5, "{zip}");
}

#[test]
fn letters_helvetica_lacks_are_kept_and_other_readers_asked_to_draw_them() {
    let pdf = form();
    let fields = read(&Original::read(&pdf).unwrap());
    let warned = check(&fields, &[("name".into(), text("박용진"))]).unwrap();
    assert!(warned.iter().any(|w| w.contains("name")), "{warned:?}");
    let out = filled(&pdf, &[("name", text("박용진"))]);
    let fields = read_doc(&Document::load_mem(&out).unwrap());
    assert_eq!(named(&fields, "name").value, ["박용진"]);
    let doc = Document::load_mem(&out).unwrap();
    let acroform = doc.catalog().unwrap().get(b"AcroForm").unwrap();
    let acroform = doc.dereference(acroform).unwrap().1.as_dict().unwrap();
    assert!(acroform.get(b"NeedAppearances").unwrap().as_bool().unwrap());
    // Helvetica's own letters ask nothing of other readers.
    assert!(
        check(&fields, &[("name".into(), text("Ada"))])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_check_box_with_no_look_of_its_own_is_given_one() {
    let mut doc = Document::load_mem(&form()).unwrap();
    let fields = read_doc(&doc);
    let id = named(&fields, "agree").id;
    doc.get_object_mut(id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .remove(b"AP");
    let mut pdf = Vec::new();
    doc.save_to(&mut pdf).unwrap();
    let fields = read_doc(&Document::load_mem(&pdf).unwrap());
    assert_eq!(named(&fields, "agree").export_values(), ["Yes"]);
    let out = filled(&pdf, &[("agree", Answer::On(true))]);
    assert_eq!(
        field_dict(&out, "agree")
            .get(b"AS")
            .unwrap()
            .as_name()
            .unwrap(),
        b"Yes"
    );
    assert!(!look(&out, "agree", 0).is_empty());
}

#[test]
fn an_xfa_form_is_left_to_its_fields() {
    let mut doc = Document::load_mem(&form()).unwrap();
    let acroform = doc
        .catalog()
        .unwrap()
        .get(b"AcroForm")
        .unwrap()
        .as_reference()
        .unwrap();
    doc.get_object_mut(acroform)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("XFA", Object::string_literal("<xdp/>"));
    let mut pdf = Vec::new();
    doc.save_to(&mut pdf).unwrap();
    let out = filled(&pdf, &[("name", text("Ada"))]);
    let doc = Document::load_mem(&out).unwrap();
    let acroform = doc.get_dictionary(acroform).unwrap();
    assert!(
        !acroform.has(b"XFA"),
        "readers would show the XFA's data, not the fields'"
    );
}

#[test]
fn the_fields_to_sign_or_type_in_are_the_text_and_unsigned_signature_ones_read_only_too() {
    let original = Original::read(&form()).unwrap();
    let fields = sign::fields(&read(&original), 0);
    let names: Vec<&str> = fields.iter().filter_map(|f| f.name.as_deref()).collect();
    assert_eq!(
        names,
        ["name", "zip", "notes", "id", "sig", "applicant.first"]
    );
}

#[test]
fn widgets_that_repeat_their_field_s_type_are_still_its_widgets() {
    // As some writers make radio buttons: each widget saying /FT itself,
    // with no name of its own, under the field that has it.
    let mut doc = Document::load_mem(&form()).unwrap();
    let role = named(&read_doc(&doc), "role").clone();
    for w in &role.widgets {
        let d = doc.get_object_mut(w.id).unwrap().as_dict_mut().unwrap();
        d.set("FT", "Btn");
        d.set("Ff", 1 << 15);
    }
    let mut pdf = Vec::new();
    doc.save_to(&mut pdf).unwrap();
    let fields = read_doc(&Document::load_mem(&pdf).unwrap());
    assert_eq!(fields.iter().filter(|f| f.name == "role").count(), 1);
    assert_eq!(named(&fields, "role").export_values(), ["student", "staff"]);
    let out = filled(&pdf, &[("role", text("staff"))]);
    assert_eq!(
        named(&read_doc(&Document::load_mem(&out).unwrap()), "role").value,
        ["staff"]
    );
}

#[test]
fn lines_typed_in_a_field_of_many_are_no_letters_helvetica_lacks() {
    let fields = read_doc(&Document::load_mem(&form()).unwrap());
    let warnings = check(&fields, &[("notes".into(), text("one\ntwo\r\nthree"))]).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let out = filled(&form(), &[("notes", text("one\ntwo"))]);
    let doc = Document::load_mem(&out).unwrap();
    assert!(
        !doc.catalog()
            .unwrap()
            .get(b"AcroForm")
            .and_then(|a| doc.dereference(a))
            .unwrap()
            .1
            .as_dict()
            .unwrap()
            .has(b"NeedAppearances")
    );
}

#[test]
fn a_widget_turned_by_a_look_kept_apart_is_drawn_turned() {
    // `/MK` by reference, as some writers keep it: a quarter turn.
    let mut doc = Document::load_mem(&form()).unwrap();
    let w = named(&read_doc(&doc), "name").widgets[0].id;
    let mk = doc.add_object(lopdf::dictionary! { "R" => 90 });
    let d = doc.get_object_mut(w).unwrap().as_dict_mut().unwrap();
    d.set("MK", Object::Reference(mk));
    let mut pdf = Vec::new();
    doc.save_to(&mut pdf).unwrap();
    let out = filled(&pdf, &[("name", text("Ada"))]);
    let doc = Document::load_mem(&out).unwrap();
    let ap = doc.get_dictionary(w).unwrap().get(b"AP").unwrap();
    let n = doc
        .dereference(ap)
        .unwrap()
        .1
        .as_dict()
        .unwrap()
        .get(b"N")
        .unwrap();
    let look = &doc.dereference(n).unwrap().1.as_stream().unwrap().dict;
    let bbox: Vec<f32> = look
        .get(b"BBox")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_float().unwrap())
        .collect();
    // 200 wide and 20 tall on the page: 20 wide and 200 tall, turned.
    assert_eq!(bbox, [0., 0., 20., 200.]);
    assert!(look.has(b"Matrix"));
}
