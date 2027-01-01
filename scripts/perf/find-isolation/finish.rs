let ids: Vec<_> = files.iter().take(2501)
                    .map(|entry| isolated::id(entry.relative_path())).collect();
                let (s, t) = (&sample.summary, &sample.stages);
                let summary = [
                    s.cancelled as u128, s.truncated as u128, s.total_results as u128, time as u128,
                    t.metadata.as_nanos(), t.open.total.as_nanos(), t.initial_read.total.as_nanos(),
                    t.eof_check.total.as_nanos(), t.open_read.as_nanos(),
                ];
                let mut lines = vec![record];
                sample.log(|line| {
                    log(line.clone());
                    lines.push(line);
                });
                isolated::finish(&dest, ticket, mode == "on", &ids, summary, &lines)?;
