// Inserted into the disposable worker. All transitions use T108's Jobs lock.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Counts {
    generation: u64,
    released: u64,
    deliveries: u64,
    completed: u64,
    started: [u64; 2],
    active: [usize; 2],
}

impl Counts {
    fn fields(self) -> String {
        let Self { generation, released, deliveries, completed, started: [i, g], active: [a, b] } = self;
        format!("{generation},{released},{deliveries},{completed},{i},{g},{a},{b}")
    }
}

#[derive(Default)]
struct Lifecycle {
    counts: Counts,
    failed: bool,
    ready: Option<Counts>,
    start: Option<Counts>,
    end: Option<Counts>,
}

impl Jobs {
    fn schedule(&mut self) -> u64 {
        let counts = &mut self.lifecycle.counts;
        counts.generation = counts.generation.checked_add(1).unwrap();
        counts.generation
    }

    fn release(&mut self) {
        self.lifecycle.counts.released += 1;
    }

    fn deliver(&mut self, generation: u64, accepted: bool) {
        let counts = &mut self.lifecycle.counts;
        counts.deliveries += 1;
        self.lifecycle.failed |= !accepted || generation != counts.generation;
        counts.completed = generation;
    }

    fn snapshot(&self) -> Counts {
        Counts { active: self.running, ..self.lifecycle.counts }
    }

    // None means there is no current, matching index yet.
    fn ready(&mut self, project: Option<u64>, expired: bool) -> std::io::Result<bool> {
        if expired || self.lifecycle.failed {
            return Err(std::io::Error::other("Git failed or readiness deadline expired"));
        }
        let c = self.snapshot();
        if c.generation == 0 || project != Some(c.generation)
            || c.completed != c.generation || c.released != c.generation
            || c.active != [0, 0] || c.started.contains(&0)
        {
            return Ok(false);
        }
        self.lifecycle.ready = Some(c);
        Ok(true)
    }

    fn returned(&self, project: Option<u64>) -> std::io::Result<String> {
        let l = &self.lifecycle;
        let (Some(ready), Some(start), Some(end)) = (l.ready, l.start, l.end) else {
            return Err(std::io::Error::other("missing readiness or worker endpoints"));
        };
        let returned = self.snapshot();
        let line = format!("isolated_git_ready ready={} start={} end={} returned={}",
                           ready.fields(), start.fields(), end.fields(), returned.fields());
        if l.failed || project != Some(ready.generation)
            || ready != start || start != end || end != returned
            || self.overlap.iter().any(|o| o.jobs != 0 || !o.busy.is_zero())
        {
            return Err(std::io::Error::other(format!("background race: {line}")));
        }
        Ok(line)
    }
}
