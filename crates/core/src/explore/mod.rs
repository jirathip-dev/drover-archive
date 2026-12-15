use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;

pub mod recipe;
pub mod sandbox;

/// `drover doctor`'s rows: for each fleet whose `explore` job is on, its `## Explore` recipe at the integration head.
pub fn doctor(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let live = recipe::Live::of(ctx, cfg);
    let on = cfg
        .fleet
        .iter()
        .filter(|(_, f)| f.jobs.get("explore").is_some_and(|j| j.every > 0));
    on.map(|(name, f)| {
        let at = format!("origin/{}", f.integration);
        let text = crate::forge::git::show_file(r, &f.local_path(), &at, crate::verify::RECIPE).unwrap_or_default();
        let fix = format!(
            "add a ## Explore block to {} (docs/architecture/explore/shapes.md)",
            crate::verify::RECIPE
        );
        match recipe::parse(&text).map(|o| o.map(|rc| recipe::check(&rc, &live).map(|()| rc))) {
            Ok(Some(Ok(rc))) => format!("✓ explore {name} — {} recipe at {at}", rc.kind()),
            Ok(Some(Err(e))) => format!("! explore {name} — {e:#}"),
            Ok(None) => format!("! explore {name} — no explore recipe at {at} → {fix}"),
            Err(e) => format!("! explore {name} — {e:#} at {at} → fix it in {}", crate::verify::RECIPE),
        }
    })
    .collect()
}
