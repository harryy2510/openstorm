// Use T95's bounded stderr drain for every child, including a failed handshake.
// A failed measurement still has a PID. A failed spawn does not.
fn observed_child<T>(
    name: &str, app: &Path, env: &Vec<(String, String)>, session: &str,
    input: Option<&Path>, place: Option<(usize, usize)>, log: &Path,
    measure: impl FnOnce(&mut Run) -> io::Result<T>,
) -> io::Result<T> {
    driver::observe(name, app, session, input, place, env, |settings| {
        let actual = if session == "warmup" { "startup" } else { session };
        let mut pid = None;
        let result = editor_logs::capture(log, |stderr| {
            let mut run = Run::start_with_stderr(app, settings, actual, input, stderr)?;
            let result = measure(&mut run);
            pid = Some(run.pid());
            result
        });
        match pid {
            Some(id) => Ok((id, result)),
            None => Err(result.err().unwrap_or_else(|| io::Error::other("lost child"))),
        }
    })
}
