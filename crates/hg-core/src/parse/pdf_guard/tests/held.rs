//! Forms within each other, each of which stays in memory while the next is read.

use super::*;

/// One page for each number, which draws that form. Each form draws the one before it.
fn nested(pages: &[usize]) -> Vec<u8> {
    let mut doc = document(plain(&vec![&b"/Form Do "[..]; pages.len()]), |_, _| {});
    let draws = |id: ObjectId| dict([("XObject", dict([("Form", id.into())]).into())]);
    let mut forms: Vec<ObjectId> = Vec::new();
    for _ in 0..4 {
        let mut content = b"0 ".repeat(5_000_000);
        if !forms.is_empty() {
            content.splice(0..0, *b"/Form Do ");
        }
        let mut form = compressed(content);
        form.dict.set("Subtype", name("Form"));
        if let Some(last) = forms.last() {
            form.dict.set("Resources", draws(*last));
        }
        forms.push(doc.add_object(form));
    }
    for (id, form) in doc.page_iter().collect::<Vec<_>>().into_iter().zip(pages) {
        let page = doc.get_dictionary_mut(id).unwrap();
        page.set("Resources", draws(forms[*form]));
    }
    bytes(doc)
}

#[test]
fn forms_that_draw_each_other_are_not_all_held_at_once() {
    // As much as one page and one form may hold is still read.
    assert!(extract_pages(&nested(&[1]), "a.pdf").is_ok());
    too_big(&nested(&[3]));
    // Nor when the inner ones were looked at before.
    too_big(&nested(&[2, 3]));
}
