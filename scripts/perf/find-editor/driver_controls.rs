mod driver;
use driver::{complete, finish, observe, prepare};
use std::io;
use std::path::Path;
use std::process::Command;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let work = Path::new(&args[1]);
    let root = work.join("project");
    let app = Path::new("/bin/sh");
    let case = args[2].as_str();
    let editor = case == "editor";
    let keys = "101,102,103,104,105,106";
    for invalid in ["", "0,1,2,3,4,5", "1,2,3,4,5,1", "1,02,3,4,5,6",
                    "1,2,3,4,5,18446744073709551616", "1,2,3,4,5,6,7"] {
        assert!(prepare(work, &root, editor, 3, "on", invalid).is_err());
    }
    assert!(prepare(work, &root, editor, 3, "yes", keys).is_err());
    prepare(work, &root, editor, 3, "on", keys)?;
    assert!(finish().is_err());
    assert!(complete(&[], None).is_err());
    let launch = |target: &str, kind: &str, input: Option<&Path>, place| {
        let mut env = Vec::new();
        if case == "override" {
            env.push(("ISOLATED_TICKET".into(), "88".into()));
        }
        observe(target, app, kind, input, place, &env, |settings| {
            let mut child = Command::new(app).args(["-c", r#"
                printf '%s %s %s %s\n' "$$" "${ISOLATED_TICKET-X}" "${ISOLATED_MODE-X}" "${ISOLATED_SIDECAR-X}" >> actual
                [ "$1" != failure ]"#, "driver", case])
                .current_dir(work).envs(settings.iter().cloned()).spawn()?;
            let result = child.wait()?.success().then_some(()).ok_or_else(|| io::Error::other("exit"));
            Ok((child.id(), result))
        })
    };
    if editor {
        for name in ["pr", "main"] {
            launch(name, "warmup", None, None)?;
            complete(&[], None)?;
        }
        let mut targets = ["pr", "main"];
        for round in 1..=3 {
            for kind in ["startup", "open"] {
                for _ in 0..5 {
                    for name in targets {
                        let small = work.join("5000.ts");
                        launch(name, kind, (kind == "open").then_some(small.as_path()), None)?;
                        complete(&[12.25], None)?;
                    }
                    targets.reverse();
                }
            }
            targets.reverse();
            for (p, name) in (if round == 2 { ["main", "pr"] } else { ["pr", "main"] })
                .into_iter().enumerate() {
                for (kind, path) in [("type", "5000.ts"), ("scroll", "10000.ts")] {
                    launch(name, kind, Some(&work.join(path)), Some((round, p+1)))?;
                    assert!(complete(&[1.], Some(u64::MAX)).is_err());
                    complete(&[0.125; 999], Some(1))?;
                }
            }
        }
    }
    for (i, name) in ["pr", "main", "main", "pr", "pr", "main"].into_iter().enumerate() {
        let place = Some((i/2+1, i%2+1));
        if case == "skip" && i == 1 { return finish(); }
        launch(name, "search", Some(&root), place)?;
        assert!(complete(&[1.0; 99], None).is_err());
        if case == "truncate" {
            std::fs::write(work.join("children.jsonl"), "")?;
        }
        complete(&[0.5; 100], None)?;
        launch(name, "find_in_files", Some(&root), place)?;
        complete(&[i as f64 + 0.125], None)?;
    }
    assert!(launch("pr", "search", Some(&root), Some((4, 1))).is_err());
    if case == "overwrite" {
        let path = work.join("children.jsonl");
        let text = std::fs::read_to_string(&path)?;
        std::fs::write(path, text.replacen("prepared", "tampered", 1))?;
    }
    finish()
}
