use super::card::picked;
use crate::serve::kit::{plain, sheet, titled, Kind};
use crate::serve::screens::pages;
use crate::serve::screens::parts::{chip, chips, chips_block, Q};
use crate::serve::QueueCard;
use blocks_core as k;

pub(super) fn done_screen(c: &QueueCard, q: &Q) -> k::Block {
    let f = &c.name;
    let (done, more) = pages::page("/screens/queue/done", q, c.done.iter().map(|d| ((d.t, d.issue), d)));
    let rows: Vec<k::Block> = (done.into_iter())
        .map(|d| {
            let sha: String = d.sha.as_deref().unwrap_or("?").chars().take(7).collect();
            let at = format!("{:02}:{:02} UTC", d.t % 86_400 / 3600, d.t % 3600 / 60);
            let title = format!("#{} {}", d.issue, d.title.as_deref().unwrap_or_default());
            titled(format!("done-{}-{}", d.issue, d.t), title.trim_end())
                .subtitle(plain(format!("merged {at} · {sha}")))
                .value(d.age.as_str())
                .accessory(k::Accessory::Chevron)
                .tap(sheet(format!("/screens/issue?repo={f}&issue={}", d.issue)))
                .block()
        })
        .collect();
    let mut list = k::List::new(rows).id("done-list");
    list.next = more.map(k::More::Link);
    k::Screen::new()
        .id(format!("done-{f}"))
        .title(format!("{f} · done today"))
        .blocks(vec![list.block()])
        .block()
}

const FILTERS: [(&str, &str); 5] = [
    ("new", "new"),
    ("30", ">30 days"),
    ("90", ">90 days"),
    ("ac", "has AC"),
    ("pr", "in a closed PR"),
];

pub(super) fn backlog(now: u64, c: &QueueCard, q: &Q) -> Option<k::Block> {
    let (f, b) = (&c.name, c.backlog.as_ref()?);
    let on = picked(q, "on");
    let words = q.get("q").map_or(String::new(), |w| w.to_lowercase());
    let search: k::Field = k::TextField::new(format!("{f}.q"))
        .label("Search")
        .value(k::FieldValue::Text(words.clone()))
        .placeholder("search #, title, label")
        .into();
    let mut is = vec![];
    for (n, i) in b.issues.iter().filter_map(|(n, i)| Some((n.parse::<u64>().ok()?, i))) {
        let age = now.saturating_sub(crate::usage::epoch(&i.created).unwrap_or(now)) / 86_400;
        let pass = |k: &&str| match *k {
            "new" => age < 7,
            "30" => age > 30,
            "90" => age > 90,
            "ac" => i.ac,
            _ => i.pr,
        };
        let text = format!("#{n} {} {}", i.title, i.labels.join(" ")).to_lowercase();
        if on.iter().all(pass) && words.split_whitespace().all(|w| text.contains(w)) {
            let label = [format!("#{n} {}", i.title), i.labels.join(", ")].join(" · ");
            let pick = k::ToggleField::new(format!("{f}.pick.{n}"))
                .label(label.trim_end_matches(" · "))
                .value(k::FieldValue::Flag(false));
            is.push(((n, 0), k::Field::from(pick)));
        }
    }
    let (picks, more) = pages::page("/screens/backlog", q, is);
    let fields: Vec<k::Field> = std::iter::once(search).chain(picks).collect();
    let opts: Vec<k::ChoiceOption> = FILTERS.iter().map(|(v, l)| chip(v, *l)).collect();
    let read = format!(
        "read {} ago · Drive now reads it again; ticked ones queue as needs-check",
        b.ago
    );
    let mut form = k::Form::new(fields).id(format!("bl-{f}"));
    form.next = more;
    let on = chips(format!("{f}.on"), opts)
        .id("on")
        .multi(true)
        .selected(on.iter().map(|s| (*s).to_string()).collect::<Vec<_>>())
        .action("filter");
    let issues = k::Section::new(vec![form.block()])
        .id("issues")
        .header("open, not queued")
        .footer(read);
    let done = k::Submit {
        label: "Queue ticked".into(),
        action: "queue".into(),
        ..k::Submit::default()
    };
    let title = format!("{f} backlog · {} open", b.issues.len());
    Some(
        k::Modal::new(title, vec![chips_block(on), issues.block()])
            .id(format!("backlog-{f}"))
            .cancel("Cancel")
            .done(done)
            .block(),
    )
}
