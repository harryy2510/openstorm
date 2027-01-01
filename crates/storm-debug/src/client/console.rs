use std::sync::Arc;

use super::{MAX_CONSOLE_LINES, shorten};

pub(super) fn prepare(output: &str) -> Vec<Arc<str>> {
    let mut rows: Vec<_> = output
        .lines()
        .rev()
        .take(MAX_CONSOLE_LINES)
        .map(|line| {
            #[cfg(test)]
            MATERIALIZED.set(MATERIALIZED.get() + 1);
            Arc::from(shorten(line))
        })
        .collect();
    rows.reverse();
    rows
}

#[cfg(test)]
thread_local! {
    static MATERIALIZED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::MATERIALIZED;
    use crate::client::*;

    fn scenario(run: impl FnOnce(&mut Client<'_>, &async_channel::Receiver<()>)) {
        // Output events need no requests or replies from the adapter.
        let mut command = Command::new("python3");
        command.args(["-c", "pass"]);
        let mut adapter = Session::spawn(command).unwrap();
        let (changed, notifications) = async_channel::bounded(1);
        let publish = Publish {
            state: Arc::default(),
            changed,
        };
        let mut client = Client::new(&mut adapter, &publish, json!({}), Breakpoints::new());
        run(&mut client, &notifications);
    }

    fn output(client: &mut Client<'_>, text: &str) {
        let body = json!({"output": text});
        MATERIALIZED.set(0);
        client.event(None, "output", body).unwrap();
        assert!(MATERIALIZED.get() <= 1000);
    }

    fn rows(client: &Client<'_>) -> Vec<String> {
        let state = client.publish.state.lock().unwrap();
        state.console.iter().map(ToString::to_string).collect()
    }

    // Main 4287d54, Publish::console, starting with an empty ring.
    fn first_hundred_lose_diagnostic(text: &str) {
        let mut old = VecDeque::<Arc<str>>::new();
        for line in text.lines().take(MAX_ROWS) {
            if old.len() == MAX_CONSOLE_LINES {
                old.pop_front();
            }
            old.push_back(shorten(line).into());
        }
        assert_eq!(old.len(), 100);
        assert_eq!(&*old[99], "line 100");
        assert!(!old.iter().any(|line| line.contains("ERROR")));
    }

    #[test]
    fn debug_console_batches() {
        for count in [101_usize, 1000, 1501] {
            for terminated in [true, false] {
                let mut expected = Vec::new();
                let mut lines = Vec::new();
                for i in 1..=count {
                    let line = if i == count {
                        format!("ERROR at line {i}")
                    } else if i % 47 == 0 {
                        String::new()
                    } else {
                        format!("line {i}")
                    };
                    let ending = if i == count && !terminated {
                        ""
                    } else if i % 2 == 0 {
                        "\r\n"
                    } else {
                        "\n"
                    };
                    lines.push(format!("{line}{ending}"));
                    expected.push(line);
                }
                first_hundred_lose_diagnostic(&lines.concat());
                let suffix = &expected[count.saturating_sub(1000)..];
                for sizes in [&[count][..], &[7, 313, 2, 91], &[1]] {
                    scenario(|client, _| {
                        let mut rest = lines.as_slice();
                        for &size in sizes.iter().cycle() {
                            let (chunk, tail) = rest.split_at(size.min(rest.len()));
                            output(client, &chunk.concat());
                            rest = tail;
                            if rest.is_empty() {
                                break;
                            }
                        }
                        let actual = rows(client);
                        assert_eq!(actual.last(), expected.last());
                        assert_eq!(actual, suffix);
                    });
                }
            }
        }
    }

    #[test]
    fn debug_console_eviction() {
        scenario(|client, _| {
            let mut expected: Vec<_> = (0..1000).map(|i| format!("old {i}")).collect();
            output(client, &expected.join("\n"));
            assert_eq!(rows(client), expected);
            output(client, "old 999\n");
            expected.remove(0);
            expected.push("old 999".into());
            assert_eq!(rows(client), expected);

            let exact = format!("{}🦀", "a".repeat(1020));
            let short = "b".repeat(1021);
            expected = (0..998).map(|i| format!("new {i}")).collect();
            let mut burst = "discard\n".repeat(500_000);
            burst.push_str(&expected.join("\n"));
            burst.push_str(&format!("\n{exact}extra\n{short}🦀extra\n"));
            expected.extend([exact, short]);
            output(client, &burst);
            assert_eq!(MATERIALIZED.get(), 1000);
            assert_eq!(rows(client), expected);

            for text in ["again", "again", "last"] {
                output(client, text);
                expected.remove(0);
                expected.push(text.into());
                assert_eq!(rows(client), expected);
            }
        });
    }

    #[test]
    fn debug_console_events() {
        scenario(|client, notifications| {
            let mut expected = Vec::new();
            let categories = [
                Some("stdout"),
                Some("stderr"),
                Some("console"),
                None,
                Some("custom"),
            ];
            for (revision, category) in (1..).zip(categories) {
                let text = category.unwrap_or("missing");
                let output = format!("{text}\r\n\n{text}\r");
                let body = match category {
                    Some(name) => json!({"category": name, "output": output}),
                    None => json!({"output": output}),
                };
                client.event(None, "output", body).unwrap();
                expected.extend([text.to_owned(), String::new(), format!("{text}\r")]);
                assert_eq!(rows(client), expected);
                assert_eq!(client.publish.state.lock().unwrap().revision, revision);
                notifications.try_recv().unwrap();
                assert!(notifications.is_empty());
            }

            let revision = categories.len() as u64;
            let hidden = json!({"category": "telemetry", "output": "hidden\n"});
            client.event(None, "output", hidden).unwrap();
            assert_eq!(rows(client), expected);
            assert_eq!(client.publish.state.lock().unwrap().revision, revision);
            assert!(notifications.is_empty());

            output(client, "first");
            output(client, "second");
            expected.extend(["first".to_owned(), "second".to_owned()]);
            assert_eq!(rows(client), expected);
            assert_eq!(client.publish.state.lock().unwrap().revision, revision + 2);
            notifications.try_recv().unwrap();
            assert!(notifications.is_empty());
        });
    }
}
