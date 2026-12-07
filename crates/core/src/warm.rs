use crate::forge::git;
use crate::runner::Runner;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug)]
pub(crate) struct Cloned {
    pub(crate) secs: u64,
}

pub(crate) fn clone_into(
    r: &dyn Runner,
    from: &Path,
    to: &Path,
    sources: &Path,
    skip: &[&str],
) -> Result<Cloned, String> {
    use std::os::unix::fs::MetadataExt;
    let at = crate::clock::instant();
    if !from.is_dir() || to.exists() {
        return Err(format!(
            "nothing to clone from {} into {}",
            from.display(),
            to.display()
        ));
    }
    let parent = to.parent().ok_or("no parent folder")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let tmp = parent.join(format!(".{name}.clone"));
    std::fs::remove_dir_all(&tmp).ok();
    let (s, t) = (from.to_string_lossy(), tmp.to_string_lossy());
    let args: Vec<String> = match cfg!(target_os = "macos") {
        true if dev(from) != dev(parent) => return Err("another volume, no clone".into()),
        true => crate::runner::argv(&["-cR", &s, &t]),
        false => crate::runner::argv(&["-R", "--reflink=always", &s, &t]),
    };
    let done = match r.run("cp", &args) {
        Ok(o) if o.code == 0 => std::fs::rename(&tmp, to).map_err(|e| e.to_string()),
        Ok(o) => Err(format!("cp exit {}: {}", o.code, o.stderr.trim())),
        Err(e) => Err(format!("cp cannot start: {e:#}")),
    };
    if let Err(e) = done {
        std::fs::remove_dir_all(&tmp).ok();
        return Err(e);
    }
    drop_named(to, skip, 3);
    newer(r, sources)?;
    Ok(Cloned {
        secs: at.elapsed().as_secs(),
    })
}

fn drop_named(dir: &Path, skip: &[&str], depth: u32) {
    if depth == 0 || skip.is_empty() {
        return;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if !p.is_dir() || p.is_symlink() {
            continue;
        }
        if skip.iter().any(|s| e.file_name() == *s) {
            std::fs::remove_dir_all(&p).ok();
        } else {
            drop_named(&p, skip, depth.saturating_sub(1));
        }
    }
}

fn newer(r: &dyn Runner, sources: &Path) -> Result<(), String> {
    let files = git::tracked(r, sources).map_err(|e| format!("the sources' files: {e}"))?;
    let now = UNIX_EPOCH + Duration::from_nanos(u64::try_from(crate::clock::nanos()).unwrap_or(u64::MAX));
    for f in files {
        let times = std::fs::FileTimes::new().set_modified(now).set_accessed(now);
        if let Ok(file) = std::fs::File::open(sources.join(&f)) {
            file.set_times(times).ok();
        }
    }
    Ok(())
}
