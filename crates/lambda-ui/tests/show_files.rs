//! Show export and import in Setup, drawn without a window, through a
//! file link in memory.

mod support;

use lambda_ui::screens::setup::Section;
use std::cell::RefCell;
use std::rc::Rc;

use lambda_model::{ShowId, cbor, load_show};
use lambda_ui::{FakeLink, FileAnswer, FileKind, FileLink};
use support::demo_show;
use support::harness::{Harness, contains, shows};

/// What the operator's files did, and the answer that the test gives next.
#[derive(Default)]
struct Files {
    opened: usize,
    saved: Vec<(String, Vec<u8>)>,
    answer: Option<FileAnswer>,
}

/// A [`FileLink`] on [`Files`] that the test reads and answers.
#[derive(Clone, Default)]
struct TestFiles(Rc<RefCell<Files>>);

impl FileLink for TestFiles {
    fn open(&mut self, _: FileKind) {
        self.0.borrow_mut().opened += 1;
    }

    fn save(&mut self, _: FileKind, name: &str, bytes: Vec<u8>) {
        self.0.borrow_mut().saved.push((name.to_owned(), bytes));
    }

    fn poll(&mut self) -> Option<FileAnswer> {
        self.0.borrow_mut().answer.take()
    }
}

/// Review finding: Setup had no export or import, so a show moved between
/// engines only over SSH. Export keeps a stored show as a file; Import
/// refuses a file of a newer build at once, and sends a show file to the
/// library, which then lists it.
#[test]
fn a_stored_show_exports_to_a_file_and_a_show_file_imports() {
    let fake = FakeLink::new(demo_show());
    let files = TestFiles::default();
    let mut ui = Harness::new(&fake);
    let app = std::mem::replace(
        &mut ui.app,
        lambda_ui::LambdaApp::new(&ui.ctx, Box::new(fake.clone()), None),
    );
    ui.app = app.with_files(Box::new(files.clone()));
    ui.open_setup(Section::Show);
    ui.click_text("Save");
    let name = fake.show().name;
    // The library row of the stored show, not the Show card's title.
    ui.click_in_row("running", &name);
    ui.click_text("Export…");
    ui.frames(3);
    let (file, bytes) = files.0.borrow().saved.first().cloned().unwrap();
    assert_eq!(file, format!("{name}.show"));
    assert_eq!(load_show(&bytes).unwrap(), fake.library()[0]);
    files.0.borrow_mut().answer = Some(FileAnswer::Saved("/tmp/x.show".into()));
    assert!(shows(&ui.frames(2), "Exported to /tmp/x.show."));

    // A document of a show format from a newer build.
    // Its answer comes while another section shows, with a confirmation
    // armed there: Show opens with the answer, and the arm, now out of
    // sight, ends.
    let newer = cbor::encode(&std::collections::BTreeMap::from([(0_u8, 999_u16)]));
    ui.click_text("Import…");
    assert_eq!(files.0.borrow().opened, 1);
    ui.open_setup(Section::Engine);
    ui.click_text("Restart the engine");
    assert!(ui.app.view_mut().armed.is_some());
    files.0.borrow_mut().answer = Some(FileAnswer::Opened {
        name: "next.show".into(),
        bytes: newer,
    });
    assert!(contains(&ui.frames(2), "next.show is from a newer Lambda"));
    assert_eq!(ui.app.view_mut().setup.section, Section::Show);
    assert_eq!(ui.app.view_mut().armed, None);

    // A cancelled dialog shows nothing new: the section stays.
    ui.click_text("Import…");
    ui.open_setup(Section::Audio);
    files.0.borrow_mut().answer = Some(FileAnswer::Cancelled);
    ui.frames(2);
    assert_eq!(ui.app.view_mut().setup.section, Section::Audio);
    ui.open_setup(Section::Show);
    assert_eq!(fake.library().len(), 1);

    let mut other = demo_show();
    other.id = ShowId::generate();
    other.name = "Guest band".into();
    ui.click_text("Import…");
    files.0.borrow_mut().answer = Some(FileAnswer::Opened {
        name: "guest.show".into(),
        bytes: cbor::encode(&other),
    });
    let painted = ui.frames(6);
    assert!(shows(&painted, "Imported \"Guest band\" to the library."));
    assert!(shows(&painted, "Guest band"));
    assert_eq!(fake.library().last(), Some(&other));

    // The same show again, while another section shows: its confirmation
    // opens Show, so it does not wait out of sight.
    ui.click_text("Import…");
    ui.open_setup(Section::Audio);
    files.0.borrow_mut().answer = Some(FileAnswer::Opened {
        name: "guest.show".into(),
        bytes: cbor::encode(&other),
    });
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().setup.section, Section::Show);
    assert!(shows(&painted, "Confirm import"));
}
