use super::*;

#[test]
fn run_discovery_cancel_scripts() {
    use Step::*;

    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let dir = root.join("packages/app");
    fs::create_dir_all(&dir).unwrap();
    fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
    let mut json = String::from(r#"{"scripts":{"#);
    for i in 0..10_000 {
        json.push_str(&format!(r#""-bad{i}":"","good{i}":"","#));
    }
    json.pop();
    json.push_str("}}");
    assert!(json.len() < MAX_JSON_BYTES);
    fs::write(dir.join("package.json"), json).unwrap();

    // Seven absent lockfiles in each of app and packages, then two at root.
    for (stop, at, ancestors, probes, scripts, candidates) in [
        (Walked, 1, 0, 0, 0, 0),
        (Ancestor, 2, 2, 7, 0, 0),
        (Probe, 9, 2, 9, 0, 0),
        (Script, 5_000, 3, 16, 5_000, 0),
        (Candidate, 5_000, 3, 16, 15_000, 5_000),
    ] {
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let mut hits = 0;
        let result = scan(root, &cancel, MAX_CANDIDATES, &mut |event| {
            events.push(event);
            if event == stop {
                hits += 1;
                if hits == at {
                    cancel.store(true, Ordering::Release);
                }
            }
        });
        let count = |step| events.iter().filter(|&&e| e == step).count();
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(count(Ancestor), ancestors, "{stop:?}");
        assert_eq!(count(Probe), probes, "{stop:?}");
        assert_eq!(count(Script), scripts, "{stop:?}");
        assert_eq!(count(Candidate), candidates, "{stop:?}");
        assert_eq!(count(Sort), 0);
        assert_eq!(count(Publish), 0);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}

fn candidates() -> Vec<Configuration> {
    (0..50_000)
        .map(|i| Configuration {
            name: format!("task-{}", i % 53),
            cwd: format!("dir-{}", i % 7).into(),
            target: Target::Node {
                file: format!("{i}.js").into(),
            },
            arguments: Vec::new(),
        })
        .collect()
}

#[test]
fn run_discovery_cancel_order() {
    let mut expected = candidates();
    expected.sort_by(|a, b| (&a.name, &a.cwd).cmp(&(&b.name, &b.cwd)));
    let active = AtomicBool::new(false);
    let found = finish(candidates(), false, &active, &mut |_| {}).unwrap();
    assert_eq!(found.configurations, expected);

    for stop in [Step::Comparison, Step::Publish] {
        let cancel = AtomicBool::new(false);
        let mut comparisons = 0;
        let mut published = false;
        let result = finish(candidates(), false, &cancel, &mut |event| {
            if event == Step::Comparison {
                comparisons += 1;
            }
            published |= event == Step::Publish;
            if event == stop && (published || comparisons == 25_000) {
                cancel.store(true, Ordering::Release);
            }
        });
        assert!(cancel.load(Ordering::Acquire));
        if stop == Step::Comparison {
            assert_eq!(comparisons, 25_000);
            assert!(!published);
        }
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
