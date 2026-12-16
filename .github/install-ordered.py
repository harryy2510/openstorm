"""Install the experiment only in the ephemeral Actions checkout."""
from pathlib import Path
import shutil

src = Path("crates/storm-search/src")
(src / "find").mkdir(exist_ok=True)
shutil.copyfile(".github/ordered.rs", src / "find/ordered.rs")
with (src / "find.rs").open("a") as out:
    out.write("\nmod ordered;\npub use ordered::{Evidence, Work, first_ordered};\n")
with (src / "lib.rs").open("a") as out:
    out.write("\npub use find::{Evidence, Work, first_ordered};\n")

path = Path("crates/storm-app/src/perf/search.rs")
code = path.read_text()


def replace(old, new):
    global code
    if code.count(old) != 1:
        raise ValueError(f"source mismatch for {old!r}")
    code = code.replace(old, new)


replace("let time = worker::measure(|| first_text_hit(&root, &files, delay))?;", """
        let time = worker::measure(|| first_text_hit(&root, &files, delay))?;
        let (parallel, returned, evidence) = ORDERED.lock().unwrap().take().unwrap();
        let found = evidence.hit.as_ref().unwrap();
        let relative = found.path.strip_prefix(&root).unwrap();
        eprintln!("find_ordered parallel={} returned_us={} order_hash={} hits={}",
            u8::from(parallel), returned, evidence.order_hash, found.hits.len());
        eprintln!("find_identity {:?} {:?}", relative, found.hits);
        for (tag, w) in [("find_callback", evidence.at_callback), ("find_final", evidence.final_work)] {
            eprintln!("{tag} metadata={} opens={} reads={} completed={} bytes={} read_ns={}",
                w.metadata, w.opens, w.reads, w.completed, w.bytes, w.read_ns);
        }""")
replace("fn first_text_hit(root:", """
static ORDERED: Mutex<Option<(bool, u64, storm_search::Evidence)>> = Mutex::new(None);

fn first_text_hit(root:""")
replace("    let start = Instant::now();\n    let cancel", """
    let parallel = std::env::var("VARIANT").as_deref() == Ok("probe");
    let start = Instant::now();
    let cancel""")
replace("let stages = storm_search::find_in_files_with_stages(", """
    let (summary, stages, evidence) = storm_search::first_ordered(""")
replace("        &cancel,\n        |_| {", "        &cancel,\n        parallel,\n        |_| {")
replace("*FIND_STAGES.lock().unwrap() = Some(stages);", """
    let returned = micros(start);
    *ORDERED.lock().unwrap() = Some((parallel, returned, evidence));
    *FIND_STAGES.lock().unwrap() = Some((summary, stages));""")
path.write_text(code)
