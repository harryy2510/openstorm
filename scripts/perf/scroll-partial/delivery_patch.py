"""Return patched sources for T162's disposable build. Never edit a checkout here."""
from hashlib import sha1
from pathlib import Path

S = "9a677bcc42524629decdba2f120d3dcaee4edf3a"
P = "2a0ae4b7617dc139213a9c9489082fbba7d54fe4"
M = "378ff4dee4f37ad6e23fee0212da9b89efff8176"


def blob(text):
    data = text.encode()
    return sha1(f"blob {len(data)}\0".encode() + data).hexdigest()


def once(text, site, replacement):
    if text.count(site) != 1:
        raise ValueError(f"unexpected hook site {site}")
    return text.replace(site, replacement)


def patch(revision, editor, highlight):
    side = {S: "S", P: "P", M: "M"}[revision]
    expected = (("23f08859ecfa82a29a797ef5c078b93686ed3702", "50e7378b13a9324f2e94381ca452b02a9e748758")
                if revision == M else
                ("563be8e2afac0ef4315af0aa042f3cb318b941bb", "a30456e417685cb30c390fffbf26d575bf2bb697"))
    if (blob(editor), blob(highlight)) != expected:
        raise ValueError("unrecognized editor or highlighter")
    start = editor.index("    fn update_highlights(")
    end = editor.index("    fn finish_highlight(", start)
    body = editor[start:end]
    site = "match highlighter.finish_visible(output, buffer.rope(), regions) {"
    body = once(body, site, """let delivery = highlighter.finish_visible(output, buffer.rope(), regions);
            use crate::delivery::{self, Outcome};
            delivery::outcome(match &delivery {
                Delivery::Accepted => Outcome::Accepted,
                Delivery::Retained => Outcome::Retained,
                Delivery::Disabled => Outcome::Disabled,
                Delivery::Stale => Outcome::Stale,
            });
            match delivery {""")
    site = "if let Some(output) = output {"
    body = once(body, site, "let _completion = output.as_ref().map(|_| crate::delivery::Completion);\n        " + site)
    body = once(body, "cx.notify();", "delivery::notify(); cx.notify();")
    body = once(body, "Delivery::Disabled => cx.notify(),",
                "Delivery::Disabled => { delivery::notify(); cx.notify(); }")
    site = "let work = cx.background_executor().spawn(async move { job.run() });"
    body = once(body, site, "job.observe_dispatch();\n        " + site)
    site = "    ) -> Delivery {"
    highlight = once(highlight, site, site + """
        use crate::delivery::{before, Input, ResultKind, Windows as W};
        before(output.version, W::capture(output.window.ranges().iter().cloned()), Input {
            revision: self.version, size: rope.len_bytes(), current: self.spans_current,
            full: self.full, previous: W::capture(self.covered.ranges().iter().cloned()),
            visible: W::capture(visible.iter().map(|r| visible_bytes(rope, r))),
            result: match &output.result {
                Ok(_) => ResultKind::Success,
                Err(SyntaxError::Cancelled) => ResultKind::Cancelled,
                Err(_) => ResultKind::Error,
            },
        });""")
    highlight += """
impl Job {
    pub(super) fn observe_dispatch(&self) {
        use crate::delivery::{request, Windows};
        request(self.version, Windows::capture(self.window.ranges().iter().cloned()));
    }
}
"""
    probe = Path(__file__).with_name("delivery.rs").read_text().split("#[cfg(test)]")[0]
    site = "pub fn start(binding: Binding) {"
    probe = once(probe, site, site + "\n    assert_eq!(binding.source, BUILD);")
    probe += f"\npub const BUILD: Source = Source::{side};\n"
    return {"editor.rs": editor[:start] + body + editor[end:], "highlight.rs": highlight,
            "delivery.rs": probe}  # Append 'pub mod delivery;' in the disposable lib.rs.
