"""Install the queue on the launching thread before GPUI owns it."""
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "scroll-syntax"))
from build import edit

PLATFORM = "let app = gpui_kit::application();"


def install(root):
    with (root / "crates/storm-editor/src/highlight.rs").open("a") as out:
        print((HERE / "tape.rs").read_text(), file=out)
    main = root / "crates/storm-app/src/main.rs"
    edit(main, PLATFORM, """if std::env::var_os("NATIVE_ROW_CONTROL").is_some() {
        storm_editor::highlight::tape::preload(None, 0);
    } else {
        let entries = std::env::var_os("REPLAY_FILE").map(|file| {
            assert!(std::fs::metadata(&file).unwrap().len() <= 32_000_000);
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
        });
        storm_editor::highlight::tape::preload(entries,
            std::env::var("FIXTURE_BYTES").unwrap().parse().unwrap());
    }
    """ + PLATFORM)
    return main


if __name__ == "__main__":
    # Linux control only. Stop at the actual platform boundary without a window.
    root = Path(sys.argv[1])
    main = install(root)
    edit(main, PLATFORM, """if std::env::var_os("REPLAY_FILE").is_some() {
        storm_editor::highlight::tape::check_first_request();
        println!("replay installed before GPUI");
        return;
    }
    """ + PLATFORM)
    edit(root / "crates/storm-editor/src/highlight.rs", "pub mod tape {", """pub mod tape {
    pub fn check_first_request() {
        let rope = Rope::from_str("let a = 1;");
        let mut h = Highlighter::new(Language::TypeScript);
        let job = h.request(&rope, 0..1).unwrap();
        assert!(request(&job).is_none());
        let spans = advance(false).unwrap().result.unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].range, 0..3);
    }""")
