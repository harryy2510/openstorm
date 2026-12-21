
impl JobOutput {
    pub(crate) fn playback(job: &crate::tape::Request, spans: Option<crate::tape::Runs>)
        -> (Self, Option<Arc<[[u32; 3]]>>)
    {
        let runs = spans.as_ref().map(|spans| spans.iter().map(|(r, k)|
            [r.start as u32, r.end as u32, *k as u32]).collect());
        let result = spans.map(|spans| spans.into_iter()
            .map(|(range, kind)| HighlightSpan { range, kind }).collect())
            .ok_or(SyntaxError::Cancelled);
        (Self { tree: None, version: job.revision, window: Windows::One(job.window.clone()),
                result }, runs)
    }
}
