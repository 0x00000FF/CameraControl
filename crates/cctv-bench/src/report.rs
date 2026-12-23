//! Tables in Markdown, for docs/TESTING.md and for reading.
use anyhow::Result;
use std::collections::BTreeMap;

use crate::{identity, manifest::TruthKind, run::Outcome, score::Score};

pub fn print(all: &[Outcome], failures: bool) -> Result<()> {
    let mut groups: BTreeMap<String, Score> = BTreeMap::new();
    for o in all {
        let mut names = vec!["0 all".to_owned(), format!("1 {}", o.clip.dataset())];
        names.extend(o.clip.tags.iter().map(|t| format!("2 {t}")));
        for n in names {
            groups.entry(n).or_default().add(o);
        }
    }
    println!(
        "| Footage | Clips | Min | Passages | Motion seen | Recorded | With pre-roll | Found | Hidden ones too | Split | Logged twice | Merged | Switches |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (n, s) in groups.iter().filter(|(_, s)| s.passages > 0) {
        println!(
            "| {} | {} | {:.0} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            &n[2..],
            s.clips,
            s.minutes,
            s.passages,
            s.motion,
            s.recorded,
            s.recorded_pre_roll,
            s.found,
            s.found_hidden_too,
            s.split,
            s.twice,
            s.merged,
            s.switches
        );
    }
    println!(
        "\n| Footage | Direction right | Direction wrong | Entry right | Entry wrong | Logged, nobody there | Logged, not annotated |\n|---|---|---|---|---|---|---|"
    );
    for (n, s) in groups
        .iter()
        .filter(|(_, s)| s.direction_right.of + s.extra.of > 0)
    {
        println!(
            "| {} | {} | {} | {} | {} | {} | {} |",
            &n[2..],
            s.direction_right,
            s.direction_wrong,
            s.entry_right,
            s.entry_wrong,
            s.extra,
            s.unknown
        );
    }
    println!(
        "\n| Empty scenes | Clips | Hours | Motion per hour | Logged per hour |\n|---|---|---|---|---|"
    );
    for (n, s) in groups.iter().filter(|(_, s)| s.empty_hours > 0.0) {
        let clips = all
            .iter()
            .filter(|o| {
                o.clip.truth == TruthKind::Empty
                    && (n.starts_with('0')
                        || n[2..] == *o.clip.dataset()
                        || o.clip.tags.iter().any(|t| *t == n[2..]))
            })
            .count();
        println!(
            "| {} | {clips} | {:.2} | {:.1} ({}) | {:.1} ({}) |",
            &n[2..],
            s.empty_hours,
            f64::from(s.empty_triggers) / s.empty_hours,
            s.empty_triggers,
            f64::from(s.empty_logged) / s.empty_hours,
            s.empty_logged
        );
    }

    let samples = identity::samples(all);
    if !samples.is_empty() {
        println!("\n{} passages of identified people", samples.len());
        println!(
            "| Threshold | Store looks too | Named right | Wrong name | Stranger named | Wrong, track of one person | No face | Visitor keeps number | Number shared | Too poor for a number |\n|---|---|---|---|---|---|---|---|---|---|"
        );
        for store in [false] {
            for t in [0.30f32, 0.363, 0.40, 0.45, 0.50] {
                let r = identity::evaluate(&samples, t, store);
                println!(
                    "| {t} | {store} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    r.named_right,
                    r.named_wrong,
                    r.stranger_named,
                    r.mistaken_alone,
                    r.no_face,
                    r.visitors_one_number,
                    r.numbers_shared,
                    r.no_number
                );
                if failures && t == 0.40 && store {
                    r.mistakes.iter().for_each(|m| println!("<!-- {m} -->"));
                }
            }
        }
    }

    if let Some(s) = groups.get("0 all") {
        println!(
            "\nTimestamps: {} of {} recorded pictures wrong. Dropped frames: {}.",
            s.stamps_wrong, s.stamps_checked, s.dropped
        );
        if failures {
            for (clip, t, what) in &s.failures {
                println!("{what}\t{clip}\t{t:.1}");
            }
        }
    }
    let median = |f: &dyn Fn(&Outcome) -> f32| {
        let mut v: Vec<f32> = all.iter().filter(|o| o.load.steps > 0).map(f).collect();
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    println!(
        "Step, median over clips of median / p95: {:.0} / {:.0} ms; people {:.0} / {:.0}, faces {:.0} / {:.0}, rest {:.1} / {:.1}.",
        median(&|o| o.load.step_ms[0]),
        median(&|o| o.load.step_ms[1]),
        median(&|o| o.load.persons_ms[0]),
        median(&|o| o.load.persons_ms[1]),
        median(&|o| o.load.faces_ms[0]),
        median(&|o| o.load.faces_ms[1]),
        median(&|o| o.load.rest_ms[0]),
        median(&|o| o.load.rest_ms[1]),
    );
    let mut live: BTreeMap<u32, Vec<f32>> = BTreeMap::new();
    for (ms, people) in all.iter().flat_map(|o| &o.load.boxes) {
        live.entry((*people).min(4)).or_default().push(*ms);
        live.entry(0).or_default().push(*ms);
    }
    let named: Vec<f32> = all.iter().flat_map(|o| o.load.names.clone()).collect();
    if !live.is_empty() {
        println!("\n| From frame arrival, ms | Count | p50 | p95 | p99 |\n|---|---|---|---|---|");
    }
    let row = |what: &str, mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        let at = |q: usize| v[(v.len() * q / 100).min(v.len() - 1)];
        println!(
            "| {what} | {} | {:.0} | {:.0} | {:.0} |",
            v.len(),
            at(50),
            at(95),
            at(99)
        );
    };
    for (n, v) in live {
        let people = ["any number", "one", "two", "three", "four or more"][n as usize];
        row(&format!("boxes, {people} in view"), v);
    }
    if !named.is_empty() {
        row("first face to name", named);
    }
    for o in all.iter().filter(|o| o.load.cores.is_some()) {
        println!(
            "{}: {:.2} cores, peak {} MB, {} dropped, {} steps in {:.0} s, {}",
            o.clip.id,
            o.load.cores.unwrap_or(0.0),
            o.load.peak_rss_mb,
            o.load.dropped,
            o.load.steps,
            o.seconds,
            o.load.encoder
        );
    }
    Ok(())
}
