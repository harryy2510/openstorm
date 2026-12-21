
impl Job {
    pub(crate) fn live_ticket(&self) -> crate::live::Ticket {
        let [w] = self.window.ranges() else { panic!("disjoint scroll") };
        crate::live::request(self.version, w.clone(), self.cancel.clone())
    }
}

impl JobOutput {
    pub(crate) fn live_finish(&self, ticket: crate::live::Ticket) {
        ticket.finish(self.result.is_ok(), || match &self.result {
            Ok(spans) => Some(spans.iter().map(|s| [
                s.range.start as u32, s.range.end as u32, s.kind as u32
            ]).collect()),
            Err(SyntaxError::Cancelled) => None,
            Err(_) => panic!("unexpected syntax error"),
        });
    }

    pub(crate) fn live_receive(&self) {
        let [w] = self.window.ranges() else { panic!("disjoint result") };
        crate::live::receive(self.version, w);
    }
}
