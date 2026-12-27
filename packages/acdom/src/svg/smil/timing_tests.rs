use super::super::clock::{from_seconds, seconds};
use super::*;

fn node(number: usize) -> NodeId {
    NodeId::from_u64(1 << 32 | number as u64)
}

/// The attributes of the animations `a`, `b`, `c`..., which have the nodes 1, 2, 3...
fn entries(of: &[&str]) -> Vec<Entry> {
    let node_of = |id: &str| node(usize::from(id.as_bytes()[0] - b'a') + 1);
    let entry = |(index, attributes): (usize, &&str)| {
        let attributes: Vec<(&str, &str)> = attributes
            .split('|')
            .filter_map(|a| a.split_once('='))
            .map(|(name, value)| (name.trim(), value.trim()))
            .collect();
        let attr = |name: &str| {
            let mut found = attributes.iter().filter(|(n, _)| *n == name);
            found.next().map(|(_, value)| *value)
        };
        let own = node(index + 1);
        let spec = Spec::read(attr);
        let base = |c: &Condition| match &c.moment {
            Moment::Sync { id, .. } => Some(node_of(id)),
            Moment::Repeat { id, .. } | Moment::Event { id, .. } => {
                Some(id.as_deref().map_or(own, node_of))
            }
            _ => None,
        };
        let bases = [&spec.begin, &spec.end].map(|list| list.iter().map(base).collect());
        Entry {
            node: own,
            spec,
            bases,
        }
    };
    of.iter().enumerate().map(entry).collect()
}

fn started(of: &[&str]) -> Timeline {
    let mut timeline = Timeline::default();
    timeline.set(entries(of));
    timeline.start(0, true);
    timeline
}

fn told(timeline: &mut Timeline) -> String {
    let name = |of: NodeId| {
        let names = "abcdefgh".chars();
        let mut found = names.enumerate().filter(|(i, _)| node(i + 1) == of);
        found.next().map_or('?', |(_, c)| c)
    };
    let fired = timeline.take_fired().into_iter().map(|(of, phase)| {
        let phase = match phase {
            Phase::Begin => "+".to_string(),
            Phase::End => "-".to_string(),
            Phase::Repeat(n) => format!("*{n}"),
        };
        format!("{}{phase}", name(of))
    });
    fired.collect::<Vec<_>>().join(" ")
}

/// What is told while the clock goes to each of `times`
fn run(timeline: &mut Timeline, times: &[f64]) -> Vec<String> {
    let step = |&time: &f64| {
        timeline.advance(from_seconds(time));
        told(timeline)
    };
    times.iter().map(step).collect()
}

/// The part and the repetition of the animation `a` at `time`
fn at(attributes: &str, time: f64) -> Option<(f64, u32)> {
    let mut timeline = started(&[attributes]);
    timeline.advance(from_seconds(time));
    let progress = timeline.sandwich().first().map(|(_, p)| *p)?;
    Some((progress.part, progress.repetition))
}

#[test]
fn an_animation_goes_through_its_repetitions() {
    let a = "dur=2s | repeatCount=2.5";
    assert_eq!(at(a, 0.0), Some((0.0, 0)));
    assert_eq!(at(a, 1.0), Some((0.5, 0)));
    assert_eq!(at(a, 2.0), Some((0.0, 1)));
    assert_eq!(at(a, 4.5), Some((0.25, 2)));
    assert_eq!(at(a, 5.0), None);
    let frozen = "dur=2s | repeatCount=2.5 | fill=freeze";
    assert_eq!(at(frozen, 9.0), Some((0.5, 2)));
    assert_eq!(at("dur=2s | fill=freeze", 9.0), Some((1.0, 0)));
    assert_eq!(
        at("dur=2s | repeatDur=4s | fill=freeze", 9.0),
        Some((1.0, 1))
    );
    assert_eq!(
        at("dur=1s | repeatCount=9 | end=2s | fill=freeze", 9.0),
        Some((1.0, 1))
    );
    assert_eq!(at("dur=0s", 9.0), Some((0.0, 0)), "it has no duration");
    assert_eq!(at("end=3s", 2.0), Some((0.0, 0)));
    assert_eq!(at("end=3s", 3.0), None);
    let mut timeline = started(&["dur=1s | repeatCount=3"]);
    assert_eq!(
        run(&mut timeline, &[0.0, 1.5, 1.7, 2.0, 5.0]),
        ["a+", "a*1", "", "a*2", "a-"]
    );
}

#[test]
fn min_and_max_bound_the_active_duration() {
    assert_eq!(at("dur=5s | max=2s", 2.0), None);
    assert_eq!(at("dur=1s | min=3s | fill=freeze", 2.0), Some((1.0, 0)));
    assert_eq!(
        at("dur=1s | min=3s", 2.0),
        None,
        "it is still active, with no effect"
    );
    assert_eq!(
        at("dur=5s | min=4s | max=2s", 3.0),
        Some((0.6, 0)),
        "neither counts"
    );
    let mut timeline = started(&["dur=1s | min=3s"]);
    assert_eq!(run(&mut timeline, &[0.0, 2.0, 3.0]), ["a+", "", "a-"]);
}

#[test]
fn a_begin_starts_an_active_animation_again_if_it_may() {
    let begins = |restart: &str| {
        let mut timeline = started(&[&format!("begin=0s;2s;9s | dur=5s | restart={restart}")]);
        run(&mut timeline, &[0.0, 1.0, 3.0, 6.0, 8.0, 10.0])
    };
    assert_eq!(begins("always"), ["a+", "", "a- a+", "", "a-", "a+"]);
    assert_eq!(begins("whenNotActive"), ["a+", "", "", "a-", "", "a+"]);
    assert_eq!(begins("never"), ["a+", "", "", "a-", "", ""]);
}

#[test]
fn the_first_interval_ends_after_the_start() {
    let mut timeline = started(&["begin=-5s;1s | dur=2s"]);
    assert_eq!(timeline.start_time(node(1)), Some(from_seconds(1.0)));
    let mut inside = started(&["begin=-1s;4s | dur=2s"]);
    assert_eq!(told(&mut inside), "a+");
    assert_eq!(inside.sandwich()[0].1.part, 0.5);
    assert_eq!(told(&mut timeline), "");
    let none = started(&["begin=5s | end=2s"]);
    assert_eq!(none.start_time(node(1)), None);
}

#[test]
fn animations_follow_one_another() {
    let mut timeline = started(&[
        "begin=1s | dur=2s",
        "begin=a.end+1s | dur=1s",
        "begin=b.begin-0.5s | end=b.end",
    ]);
    assert_eq!(timeline.start_time(node(3)), Some(from_seconds(3.5)));
    let steps = run(&mut timeline, &[1.0, 3.0, 3.5, 4.0, 5.0]);
    assert_eq!(steps, ["a+", "a-", "c+", "b+", "b- c-"]);
    let mut at_once = started(&["begin=1s | dur=2s", "begin=a.end+1s | dur=1s"]);
    assert_eq!(
        run(&mut at_once, &[9.0]),
        ["a+ a- b+ b-"],
        "in the order of time"
    );
}

#[test]
fn a_ring_of_animations_goes_on_and_comes_to_an_end() {
    let mut timeline = started(&["begin=0s;b.end | dur=1s", "begin=a.end | dur=1s"]);
    let steps = run(&mut timeline, &[0.5, 1.5, 2.5, 3.5, 1000.5]);
    assert_eq!(steps[..4], ["a+", "a- b+", "b- a+", "a- b+"]);
    assert!(
        timeline.animations[0].begins.0.len() < 8,
        "the past is forgotten"
    );
    // each begins the other with no time in between
    let mut endless = started(&["begin=0s;b.begin", "begin=a.begin"]);
    assert_eq!(run(&mut endless, &[1.0]), ["a+ b+"]);
    let mut zero = started(&[
        "begin=0s;b.end | dur=1s | max=0.000001s",
        "begin=a.end | dur=1s | max=0.000001s",
    ]);
    zero.advance(from_seconds(1e6));
    assert_eq!(zero.now(), from_seconds(1e6));
}

#[test]
fn repetitions_and_events_begin_others() {
    let mut timeline = started(&["dur=1s | repeatCount=5", "begin=a.repeat(2)+0.5s | dur=1s"]);
    assert_eq!(run(&mut timeline, &[2.25, 2.75]), ["a+ a*2", "b+"]);
    timeline.seek(from_seconds(0.5));
    timeline.seek(from_seconds(2.75));
    assert_eq!(told(&mut timeline), "b- b+");
    let click = Moment::Event {
        id: None,
        name: "click".into(),
    };
    let first = node(1);
    let toggle = |restart: &str| {
        let own = format!("begin=click | end=click | restart={restart}");
        let mut timeline = started(&[&own]);
        let mut out = Vec::new();
        for time in 1..5 {
            let time = from_seconds(f64::from(time));
            timeline.advance(time);
            timeline.happened(first, Some(first), &click, time);
            timeline.happened(first, Some(node(9)), &click, time);
            timeline.advance(time);
            out.push(told(&mut timeline));
        }
        out.join(",")
    };
    assert_eq!(toggle("whenNotActive"), "a+,a-,a+,a-");
    assert_eq!(toggle("always"), "a+,a- a+,a- a+,a- a+");
    assert_eq!(toggle("never"), "a+,a-,,");
}

#[test]
fn scripts_begin_and_end() {
    let first = node(1);
    let mut timeline = started(&["begin=indefinite | dur=3s"]);
    assert_eq!(run(&mut timeline, &[1.0]), [""]);
    timeline.give(first, false, from_seconds(1.0));
    timeline.give(first, true, from_seconds(2.0));
    assert_eq!(timeline.start_time(first), Some(from_seconds(2.0)));
    assert_eq!(run(&mut timeline, &[2.0]), ["a+"]);
    timeline.give(first, false, from_seconds(2.5));
    assert_eq!(run(&mut timeline, &[2.25, 2.5]), ["", "a-"]);
    assert_eq!(timeline.start_time(first), None);
    timeline.seek(from_seconds(2.1));
    assert_eq!(
        told(&mut timeline),
        "a+",
        "going back finds what scripts did"
    );
}

#[test]
fn what_repeated_before_the_start_is_one_repetition() {
    for (runs, events) in [(true, "a+ a*3 b+"), (false, "a+ b+")] {
        let mut timeline = Timeline::default();
        timeline.set(entries(&[
            "dur=1s | repeatCount=5",
            "begin=a.repeat(3) | dur=1s",
        ]));
        timeline.start(from_seconds(3.5), runs);
        assert_eq!(told(&mut timeline), events);
    }
}

#[test]
fn going_somewhere_at_once_tells_only_the_difference() {
    let mut timeline = started(&[
        "begin=5s | dur=1s | repeatCount=2",
        "begin=9s | dur=11s | repeatCount=2",
    ]);
    timeline.seek(from_seconds(10.0));
    assert_eq!(told(&mut timeline), "b+");
    timeline.seek(from_seconds(21.0));
    assert_eq!(told(&mut timeline), "");
    timeline.seek(from_seconds(6.5));
    assert_eq!(told(&mut timeline), "a+ b-");
    timeline.seek(from_seconds(4.0));
    assert_eq!(told(&mut timeline), "a-");
}

#[test]
fn many_animations_that_wait_for_one_another_take_no_long_time() {
    let start = std::time::Instant::now();
    let all = "a.begin;a.end;a.repeat(1);".repeat(1_000);
    let list = format!("begin=0s;{all} | end={all} | dur=1s | repeatCount=9");
    let mut timeline = started(&vec![list.as_str(); 40]);
    timeline.advance(from_seconds(1e5));
    assert!(
        timeline
            .animations
            .iter()
            .all(|a| a.begins.0.len() <= GIVEN + 1)
    );
    // each is told once in a while, however many there are
    let entries = (1..=5_000).map(|i| Entry {
        node: node(i),
        spec: Spec {
            begin: conditions(&format!("{i}s")),
            dur: Some(from_seconds(0.5)),
            ..Spec::default()
        },
        bases: [vec![None], Vec::new()],
    });
    let mut timeline = Timeline::default();
    timeline.set(entries.collect());
    timeline.start(0, true);
    timeline.advance(from_seconds(6e3));
    assert_eq!(timeline.take_fired().len(), 10_000);
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn attributes_change_while_it_runs() {
    let mut timeline = started(&["begin=0s | dur=5s", "begin=a.end"]);
    assert_eq!(run(&mut timeline, &[1.0]), ["a+"]);
    timeline.set(entries(&["begin=0s | dur=2s", "begin=a.end"]));
    assert_eq!(timeline.start_time(node(2)), Some(from_seconds(2.0)));
    assert_eq!(run(&mut timeline, &[2.0]), ["a- b+"]);
    timeline.set(entries(&[
        "begin=0s;4s | dur=2s",
        "begin=a.end",
        "begin=1s | dur=3s",
        "begin=0s | dur=1s",
    ]));
    assert_eq!(told(&mut timeline), "c+", "a new one is where it would be");
    assert_eq!(run(&mut timeline, &[4.0]), ["c- a+"]);
    timeline.set(entries(&["begin=0s;4s | dur=2s"]));
    assert_eq!(timeline.sandwich().len(), 1);
}

#[test]
fn the_clock_wakes_for_what_comes_next() {
    let timeline = started(&["begin=3s | dur=1s", "begin=2s"]);
    let always = |_, part| Some(part);
    assert_eq!(timeline.wakes(always).map(seconds), Some(2.0));
    let running = started(&["dur=1s"]);
    assert_eq!(running.wakes(always), Some(0));
    assert_eq!(running.wakes(|_, _| None).map(seconds), Some(1.0));
    let mut repeats = started(&["dur=2s | repeatCount=3"]);
    run(&mut repeats, &[2.5]);
    assert_eq!(repeats.wakes(always).map(seconds), Some(2.5));
    let half = |_, part| (part < 0.5).then_some(0.5);
    assert_eq!(repeats.wakes(half).map(seconds), Some(3.0));
    run(&mut repeats, &[3.0]);
    assert_eq!(repeats.wakes(half).map(seconds), Some(4.0));
    let held = started(&["begin=0s"]);
    assert_eq!(held.wakes(always), None);
}

#[test]
fn later_begins_lie_over_earlier_ones() {
    let mut timeline = started(&[
        "begin=2s | dur=9s",
        "begin=1s | dur=9s",
        "begin=2s | dur=9s",
    ]);
    timeline.advance(from_seconds(3.0));
    let order: Vec<_> = timeline.sandwich().iter().map(|(of, _)| *of).collect();
    assert_eq!(order, [2, 1, 3].map(node));
}
