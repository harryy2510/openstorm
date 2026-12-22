
pub const PHASES: [&str; 8] = [
    "main", "platform", "run", "init", "window", "render1", "paint1", "frame1",
];

#[derive(Default)]
pub struct Startup {
    pub phases: [Option<Duration>; 8],
    pub marks: [Option<(Duration, Duration)>; 2],
    last: Option<(Duration, Duration)>,
}

impl Startup {
    fn note(&mut self, event: &Event, reader: Duration) -> io::Result<()> {
        let invalid = || io::Error::other("invalid startup sequence");
        let at = event.at;
        if reader > at || self.last.is_some_and(|(r, a)| r > reader || a > at) {
            return Err(invalid());
        }
        self.last = Some((reader, at));
        match event.name() {
            "phase" => {
                let name = event.json["phase"].as_str().ok_or_else(invalid)?;
                let i = PHASES.iter().position(|&p| p == name).ok_or_else(invalid)?;
                let prior = if i == 7 { 5 } else { i };
                if self.phases[..prior].contains(&None) || self.phases[i].is_some() {
                    return Err(invalid());
                }
                self.phases[i] = Some(at);
                if name == "frame1" { self.marks[0] = Some((reader, at)); }
            }
            "first_frame" => {
                if self.phases.contains(&None) { return Err(invalid()); }
                self.marks[1] = Some((reader, at));
            }
            _ => {}
        }
        Ok(())
    }
}
