//! Delete build artifacts that cargo has not used recently.
//!
//! This relies on cargo's build-dir layout, where every compilation unit lives in its own
//! `<build-dir>/<profile>/build/<package>/<hash>/` directory with a `fingerprint/` subdirectory.
//! Deleting a unit's directory removes all of that unit's artifacts at once.
//!
//! A unit is considered used when it is rebuilt, which changes the unit directory's mtime,
//! or when cargo checks whether it is fresh, which reads its fingerprint files and so updates their atime.
//! A no-op build does not modify dependency units at all, so mtime alone would purge dependencies in daily use.
//!
//! Under the common `relatime` mount option the kernel skips atime updates when the current atime is
//! less than 24 hours old, so atimes may lag real use by up to a day.
//! Ages much under two days may purge units that are still in use.
//! Filesystems mounted `noatime` never update atime, and this command refuses to run on them.
//!
//! Incremental compilation caches under `<profile>/incremental/` are rewritten whenever their crate
//! is compiled, so they are judged by mtime.

use rmx::prelude::*;
use rmx::termcolor::{Color, ColorChoice, ColorSpec, StandardStream, WriteColor};
use rmx::{serde_json, walkdir};
use std::fs::{self, File, TryLockError};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

/// Lock files that cargo holds while building in a profile directory.
///
/// During a build cargo holds `.cargo-build-lock` exclusively and `.cargo-lock` shared.
/// Taking both exclusively ensures no cargo process is reading or writing the profile.
const LOCK_FILES: &[&str] = &[".cargo-build-lock", ".cargo-lock"];

/// Parse an age such as `36h`, `2d` or `1w`.
pub fn parse_age(s: &str) -> AnyResult<Duration> {
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .ok_or_else(|| anyhow!("age `{s}` has no unit; use h, d or w"))?;
    let (num, unit) = s.split_at(split);
    let num: f64 = num
        .parse()
        .with_context(|| format!("invalid number in age `{s}`"))?;
    let hours = match unit {
        "h" => 1.0,
        "d" => 24.0,
        "w" => 24.0 * 7.0,
        _ => bail!("unknown unit `{unit}` in age `{s}`; use h, d or w"),
    };
    Ok(Duration::from_secs_f64(num * hours * 3600.0))
}

/// Purge stale artifacts from the current workspace's build directory.
pub fn run(max_age: Duration, dry_run: bool) -> AnyResult<()> {
    let build_dir = build_directory()?;
    let mut out = stdout();
    if !build_dir.exists() {
        writeln!(
            out,
            "{} does not exist; nothing to purge",
            build_dir.display()
        )?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    check_atime_enabled(&build_dir)?;

    let reports = purge_build_dir(&build_dir, max_age, dry_run, SystemTime::now())?;
    print_reports(&mut out, &build_dir, &reports, dry_run)
}

/// Read the build directory from `cargo metadata`.
fn build_directory() -> AnyResult<PathBuf> {
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .context("failed to run `cargo metadata`")?;
    if !output.status.success() {
        bail!(
            "`cargo metadata` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let Some(dir) = metadata["build_directory"].as_str() else {
        bail!("`cargo metadata` output has no build_directory; is cargo too old?");
    };
    Ok(PathBuf::from(dir))
}

/// What happened in one profile directory.
#[derive(Debug)]
struct ProfileReport {
    profile: PathBuf,
    outcome: ProfileOutcome,
}

#[derive(Debug)]
enum ProfileOutcome {
    /// A cargo process holds the profile's locks.
    Locked,
    Purged(Purge),
}

#[derive(Debug, Default)]
struct Purge {
    units_total: usize,
    incremental_total: usize,
    purged: Vec<Purged>,
}

/// One deleted unit or incremental cache.
#[derive(Debug)]
struct Purged {
    path: PathBuf,
    kind: PurgedKind,
    age: Duration,
    bytes: u64,
}

#[derive(Debug, PartialEq)]
enum PurgedKind {
    Unit,
    Incremental,
}

fn purge_build_dir(
    build_dir: &Path,
    max_age: Duration,
    dry_run: bool,
    now: SystemTime,
) -> AnyResult<Vec<ProfileReport>> {
    let mut reports = vec![];
    for profile in profile_dirs(build_dir)? {
        let Some(_locks) = lock_profile(&profile)? else {
            reports.push(ProfileReport {
                profile,
                outcome: ProfileOutcome::Locked,
            });
            continue;
        };
        let purge = purge_profile(&profile, max_age, dry_run, now)?;
        reports.push(ProfileReport {
            profile,
            outcome: ProfileOutcome::Purged(purge),
        });
    }
    Ok(reports)
}

/// Find profile directories, `<profile>/` or `<target-triple>/<profile>/`.
///
/// A profile directory is one containing cargo's `.cargo-lock`.
/// Other directories, such as tools' output under `target/`, are left alone.
///
/// This does not require the build directory's `CACHEDIR.TAG`:
/// cargo writes it only when it creates the directory itself,
/// so it is missing when something like `mkdir -p target/site` ran before the first build.
fn profile_dirs(build_dir: &Path) -> AnyResult<Vec<PathBuf>> {
    let is_profile = |dir: &Path| dir.join(".cargo-lock").exists();
    let mut profiles = vec![];
    for dir in subdirs(build_dir)? {
        if is_profile(&dir) {
            profiles.push(dir);
            continue;
        }
        for dir in subdirs(&dir)? {
            if is_profile(&dir) {
                profiles.push(dir);
            }
        }
    }
    for profile in &profiles {
        if profile.join(".fingerprint").exists() || profile.join("deps").exists() {
            bail!(
                "{} uses cargo's old build-dir layout, which purge does not understand; \
                 run `cargo clean` to reset it",
                profile.display()
            );
        }
        if !profile.join(".cargo-build-lock").exists() {
            bail!(
                "{} has no .cargo-build-lock; unknown build-dir layout",
                profile.display()
            );
        }
    }
    profiles.sort();
    Ok(profiles)
}

/// Take cargo's locks for a profile, or `None` if a cargo process holds them.
fn lock_profile(profile: &Path) -> AnyResult<Option<Vec<File>>> {
    let mut locks = vec![];
    for name in LOCK_FILES {
        let path = profile.join(name);
        let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => locks.push(file),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", path.display()));
            }
        }
    }
    Ok(Some(locks))
}

fn purge_profile(
    profile: &Path,
    max_age: Duration,
    dry_run: bool,
    now: SystemTime,
) -> AnyResult<Purge> {
    let mut purge = Purge::default();

    let build = profile.join("build");
    if build.exists() {
        for package in subdirs_strict(&build)? {
            let mut kept_any = false;
            // Package directories may also hold files from build scripts that
            // write outside `OUT_DIR`, like Slint's `OUT_DIR/../../SLINT_DEFAULT_STYLE.txt`,
            // which was meant for the shared `build/` directory of cargo's old layout.
            // They go with the package directory once all its units are purged.
            for unit in subdirs(&package)? {
                purge.units_total += 1;
                let age = age_since(now, unit_last_used(&unit)?);
                if age > max_age {
                    purge
                        .purged
                        .push(delete(&unit, PurgedKind::Unit, age, dry_run)?);
                } else {
                    kept_any = true;
                }
            }
            if !kept_any && !dry_run {
                fs::remove_dir_all(&package)
                    .with_context(|| format!("removing {}", package.display()))?;
            }
        }
    }

    let incremental = profile.join("incremental");
    if incremental.exists() {
        for cache in subdirs(&incremental)? {
            purge.incremental_total += 1;
            let age = age_since(now, incremental_last_used(&cache)?);
            if age > max_age {
                purge
                    .purged
                    .push(delete(&cache, PurgedKind::Incremental, age, dry_run)?);
            }
        }
    }

    Ok(purge)
}

/// The latest time a unit was rebuilt or checked for freshness.
///
/// This does not use the atime of any directory,
/// since listing directories, as purge itself does, updates their atime.
fn unit_last_used(unit: &Path) -> AnyResult<SystemTime> {
    let name = file_name(unit);
    if name.len() != 16 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!(
            "{} is not a unit directory; unknown build-dir layout",
            unit.display()
        );
    }
    let mut last = fs::symlink_metadata(unit)?.modified()?;
    let fingerprint = unit.join("fingerprint");
    if !fingerprint.is_dir() {
        if is_bare_doctest_unit(unit)? {
            return Ok(last);
        }
        bail!(
            "{} has no fingerprint directory; unknown build-dir layout",
            unit.display()
        );
    }
    for entry in fs::read_dir(&fingerprint)? {
        let meta = entry?.metadata()?;
        last = last.max(meta.accessed()?).max(meta.modified()?);
    }
    Ok(last)
}

/// Whether a unit holds nothing but an empty `out/` directory.
///
/// Doctests share their unit directory with the crate's rustdoc unit.
/// Cargo creates `out/` for them but never fingerprints them, since doctests always run,
/// so `cargo test` without `cargo doc` leaves a unit like this.
/// It holds no artifacts, so its mtime, from when it was created, is a fine age.
fn is_bare_doctest_unit(unit: &Path) -> AnyResult<bool> {
    let entries: Vec<_> = fs::read_dir(unit)?.collect::<Result<_, _>>()?;
    let [out] = entries.as_slice() else {
        return Ok(false);
    };
    Ok(out.file_name() == "out"
        && out.file_type()?.is_dir()
        && fs::read_dir(out.path())?.next().is_none())
}

/// The latest time an incremental cache was written.
fn incremental_last_used(cache: &Path) -> AnyResult<SystemTime> {
    let mut last = fs::symlink_metadata(cache)?.modified()?;
    for entry in fs::read_dir(cache)? {
        last = last.max(entry?.metadata()?.modified()?);
    }
    Ok(last)
}

fn delete(path: &Path, kind: PurgedKind, age: Duration, dry_run: bool) -> AnyResult<Purged> {
    let bytes = freed_bytes(path)?;
    if !dry_run {
        fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(Purged {
        path: path.to_owned(),
        kind,
        age,
        bytes,
    })
}

/// Bytes freed by deleting a directory tree.
///
/// Files with other hard links, such as binaries cargo has linked into the artifact directory,
/// free nothing.
fn freed_bytes(dir: &Path) -> AnyResult<u64> {
    let mut bytes = 0;
    for entry in walkdir::WalkDir::new(dir) {
        let meta = entry?.metadata()?;
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        if walkdir::os::unix::MetadataExt::nlink(&meta) > 1 {
            continue;
        }
        bytes += meta.len();
    }
    Ok(bytes)
}

fn age_since(now: SystemTime, then: SystemTime) -> Duration {
    // Timestamps in the future count as just used.
    now.duration_since(then).unwrap_or_default()
}

fn subdirs(dir: &Path) -> AnyResult<Vec<PathBuf>> {
    let mut dirs = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Like `subdirs`, but anything other than a directory is an error.
fn subdirs_strict(dir: &Path) -> AnyResult<Vec<PathBuf>> {
    let mut dirs = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            bail!(
                "unexpected file {}; unknown build-dir layout",
                entry.path().display()
            );
        }
        dirs.push(entry.path());
    }
    dirs.sort();
    Ok(dirs)
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// Refuse to run where atime is never updated.
#[cfg(target_os = "linux")]
fn check_atime_enabled(build_dir: &Path) -> AnyResult<()> {
    let build_dir = build_dir.canonicalize()?;
    let mountinfo = fs::read_to_string("/proc/self/mountinfo")?;
    let mount = mountinfo
        .lines()
        .filter_map(|line| {
            // Fields are: id, parent id, major:minor, root, mount point, mount options, ...
            let fields: Vec<&str> = line.split(' ').collect();
            let mount_point = PathBuf::from(unescape_mountinfo(fields.get(4)?));
            let options = *fields.get(5)?;
            build_dir
                .starts_with(&mount_point)
                .then_some((mount_point, options))
        })
        .max_by_key(|(mount_point, _)| mount_point.components().count());
    let Some((mount_point, options)) = mount else {
        bail!(
            "no mount found for {} in /proc/self/mountinfo",
            build_dir.display()
        );
    };
    if options.split(',').any(|o| o == "noatime") {
        bail!(
            "{} is mounted noatime, so cargo's reads of the build directory are not recorded \
             and purge cannot tell which artifacts are in use",
            mount_point.display()
        );
    }
    Ok(())
}

/// Decode the octal escapes, like `\040` for space, in a mountinfo path.
#[cfg(target_os = "linux")]
fn unescape_mountinfo(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes.get(i + 1..i + 4).and_then(|d| {
            let d = std::str::from_utf8(d).ok()?;
            u8::from_str_radix(d, 8).ok()
        });
        match (bytes[i], octal) {
            (b'\\', Some(byte)) => {
                out.push(byte);
                i += 4;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn stdout() -> StandardStream {
    let choice = if std::io::stdout().is_terminal() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    };
    StandardStream::stdout(choice)
}

fn print_reports(
    out: &mut StandardStream,
    build_dir: &Path,
    reports: &[ProfileReport],
    dry_run: bool,
) -> AnyResult<()> {
    if reports.is_empty() {
        writeln!(
            out,
            "no profiles in {}; nothing to purge",
            build_dir.display()
        )?;
        return Ok(());
    }
    let dim = || ColorSpec::new().set_dimmed(true).clone();
    let verb = if dry_run { "would purge" } else { "purged" };
    let mut total_bytes = 0;
    for report in reports {
        let name = report
            .profile
            .strip_prefix(build_dir)
            .unwrap_or(&report.profile);
        let purge = match &report.outcome {
            ProfileOutcome::Locked => {
                out.set_color(ColorSpec::new().set_fg(Some(Color::Yellow)))?;
                writeln!(
                    out,
                    "{}: skipped, a cargo process holds its lock",
                    name.display()
                )?;
                out.reset()?;
                continue;
            }
            ProfileOutcome::Purged(purge) => purge,
        };

        if dry_run {
            for purged in &purge.purged {
                let path = purged
                    .path
                    .strip_prefix(&report.profile)
                    .unwrap_or(&purged.path);
                write!(out, "  {}", path.display())?;
                out.set_color(&dim())?;
                writeln!(
                    out,
                    "  {} old, {}",
                    format_age(purged.age),
                    format_bytes(purged.bytes)
                )?;
                out.reset()?;
            }
        }

        let units = purge
            .purged
            .iter()
            .filter(|p| p.kind == PurgedKind::Unit)
            .count();
        let incremental = purge.purged.len() - units;
        let bytes: u64 = purge.purged.iter().map(|p| p.bytes).sum();
        total_bytes += bytes;
        out.set_color(ColorSpec::new().set_bold(true))?;
        write!(out, "{}", name.display())?;
        out.reset()?;
        write!(
            out,
            ": {verb} {units} of {} units, {incremental} of {} incremental caches, ",
            purge.units_total, purge.incremental_total
        )?;
        out.set_color(ColorSpec::new().set_fg(Some(Color::Green)))?;
        writeln!(out, "{}", format_bytes(bytes))?;
        out.reset()?;
    }
    if reports.len() > 1 {
        write!(out, "total: ")?;
        out.set_color(ColorSpec::new().set_fg(Some(Color::Green)))?;
        writeln!(out, "{}", format_bytes(total_bytes))?;
        out.reset()?;
    }
    Ok(())
}

fn format_age(age: Duration) -> String {
    let hours = age.as_secs_f64() / 3600.0;
    if hours < 48.0 {
        format!("{hours:.0}h")
    } else {
        format!("{:.1}d", hours / 24.0)
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmx::tempfile;
    use std::fs::FileTimes;

    const DAY: Duration = Duration::from_secs(24 * 3600);

    fn set_times(path: &Path, accessed: SystemTime, modified: SystemTime) {
        let times = FileTimes::new()
            .set_accessed(accessed)
            .set_modified(modified);
        File::open(path).unwrap().set_times(times).unwrap();
    }

    /// Create a unit whose files and directories were all last touched at `when`.
    fn unit(profile: &Path, package: &str, hash: &str, when: SystemTime) -> PathBuf {
        let unit = profile.join("build").join(package).join(hash);
        fs::create_dir_all(unit.join("fingerprint")).unwrap();
        fs::create_dir_all(unit.join("out")).unwrap();
        fs::write(unit.join("fingerprint/lib-x"), "fp").unwrap();
        fs::write(unit.join("out/libx.rlib"), vec![0; 1000]).unwrap();
        for path in [
            "fingerprint/lib-x",
            "out/libx.rlib",
            "fingerprint",
            "out",
            "",
        ] {
            set_times(&unit.join(path), when, when);
        }
        unit
    }

    fn build_dir() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("debug");
        fs::create_dir_all(&profile).unwrap();
        for lock in LOCK_FILES {
            fs::write(profile.join(lock), "").unwrap();
        }
        (tmp, profile)
    }

    fn purged(reports: &[ProfileReport]) -> &Purge {
        match &reports[0].outcome {
            ProfileOutcome::Purged(purge) => purge,
            ProfileOutcome::Locked => panic!("profile locked"),
        }
    }

    #[test]
    fn parses_ages() {
        assert_eq!(parse_age("2d").unwrap(), 2 * DAY);
        assert_eq!(parse_age("36h").unwrap(), Duration::from_secs(36 * 3600));
        assert_eq!(parse_age("1w").unwrap(), 7 * DAY);
        assert_eq!(parse_age("1.5d").unwrap(), Duration::from_secs(36 * 3600));
        assert!(parse_age("2").is_err());
        assert!(parse_age("2m").is_err());
        assert!(parse_age("d").is_err());
    }

    #[test]
    fn purges_old_units_and_keeps_recent() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let old = unit(&profile, "old", "0123456789abcdef", now - 5 * DAY);
        let fresh = unit(&profile, "fresh", "fedcba9876543210", now - DAY / 2);

        let reports = purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        let purge = purged(&reports);
        assert_eq!(purge.units_total, 2);
        assert_eq!(purge.purged.len(), 1);
        assert_eq!(purge.purged[0].bytes, 1002);
        assert!(!old.exists());
        assert!(
            !profile.join("build/old").exists(),
            "empty package dir removed"
        );
        assert!(fresh.exists());
    }

    #[test]
    fn fingerprint_atime_counts_as_use() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let unit = unit(&profile, "dep", "0123456789abcdef", now - 5 * DAY);
        // A no-op build reads the fingerprint without modifying anything.
        set_times(&unit.join("fingerprint/lib-x"), now - DAY, now - 5 * DAY);

        purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        assert!(unit.exists());
    }

    #[test]
    fn dry_run_deletes_nothing() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let unit = unit(&profile, "old", "0123456789abcdef", now - 5 * DAY);

        let reports = purge_build_dir(tmp.path(), 2 * DAY, true, now).unwrap();
        assert_eq!(purged(&reports).purged.len(), 1);
        assert!(unit.exists());
    }

    #[test]
    fn purges_old_incremental_caches() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let old = profile.join("incremental/old-abc");
        let fresh = profile.join("incremental/fresh-abc");
        for (dir, when) in [(&old, now - 5 * DAY), (&fresh, now)] {
            fs::create_dir_all(dir.join("s-session")).unwrap();
            set_times(&dir.join("s-session"), when, when);
            set_times(dir, when, when);
        }

        let reports = purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        assert_eq!(purged(&reports).incremental_total, 2);
        assert!(!old.exists());
        assert!(fresh.exists());
    }

    #[test]
    fn skips_locked_profiles() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let unit = unit(&profile, "old", "0123456789abcdef", now - 5 * DAY);
        let lock = File::open(profile.join(".cargo-build-lock")).unwrap();
        lock.lock_shared().unwrap();

        let reports = purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        assert!(matches!(reports[0].outcome, ProfileOutcome::Locked));
        assert!(unit.exists());
    }

    #[test]
    fn finds_target_triple_profiles() {
        let (tmp, _) = build_dir();
        let profile = tmp.path().join("x86_64-unknown-linux-gnu/release");
        fs::create_dir_all(&profile).unwrap();
        for lock in LOCK_FILES {
            fs::write(profile.join(lock), "").unwrap();
        }
        let profiles = profile_dirs(tmp.path()).unwrap();
        assert_eq!(profiles, vec![tmp.path().join("debug"), profile]);
    }

    #[test]
    fn rejects_old_layout() {
        let (tmp, profile) = build_dir();
        fs::create_dir(profile.join(".fingerprint")).unwrap();
        assert!(purge_build_dir(tmp.path(), 2 * DAY, false, SystemTime::now()).is_err());
    }

    #[test]
    fn rejects_unknown_unit_dirs() {
        let (tmp, profile) = build_dir();
        fs::create_dir_all(profile.join("build/serde-0123456789abcdef/out")).unwrap();
        assert!(purge_build_dir(tmp.path(), 2 * DAY, false, SystemTime::now()).is_err());
    }

    #[test]
    fn keeps_build_script_files_in_package_dirs_with_their_units() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let old = unit(&profile, "slint", "0123456789abcdef", now - 5 * DAY);
        let style = profile.join("build/slint/SLINT_DEFAULT_STYLE.txt");
        fs::write(&style, "fluent").unwrap();
        let fresh = unit(&profile, "slint", "fedcba9876543210", now);

        purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        assert!(!old.exists());
        assert!(style.exists());

        fs::remove_dir_all(fresh).unwrap();
        unit(&profile, "slint", "fedcba9876543210", now - 5 * DAY);
        purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        assert!(!profile.join("build/slint").exists());
    }

    #[test]
    fn purges_bare_doctest_units_by_mtime() {
        let (tmp, profile) = build_dir();
        let now = SystemTime::now();
        let old = profile.join("build/a/0123456789abcdef");
        let fresh = profile.join("build/b/fedcba9876543210");
        for (unit, when) in [(&old, now - 5 * DAY), (&fresh, now)] {
            fs::create_dir_all(unit.join("out")).unwrap();
            set_times(unit, when, when);
        }

        purge_build_dir(tmp.path(), 2 * DAY, false, now).unwrap();
        assert!(!old.exists());
        assert!(fresh.exists());
    }

    #[test]
    fn rejects_unfingerprinted_units_with_artifacts() {
        let (tmp, profile) = build_dir();
        let unit = profile.join("build/a/0123456789abcdef");
        fs::create_dir_all(unit.join("out")).unwrap();
        fs::write(unit.join("out/liba.rlib"), "").unwrap();
        assert!(purge_build_dir(tmp.path(), 2 * DAY, false, SystemTime::now()).is_err());
    }

    #[test]
    fn ignores_non_cargo_dirs() {
        let (tmp, _) = build_dir();
        let site = tmp.path().join("site/code");
        fs::create_dir_all(&site).unwrap();
        fs::write(site.join("index.html"), "").unwrap();
        set_times(&site, SystemTime::UNIX_EPOCH, SystemTime::UNIX_EPOCH);

        let profiles = profile_dirs(tmp.path()).unwrap();
        assert_eq!(profiles, vec![tmp.path().join("debug")]);
        purge_build_dir(tmp.path(), 2 * DAY, false, SystemTime::now()).unwrap();
        assert!(site.join("index.html").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unescapes_mountinfo() {
        assert_eq!(unescape_mountinfo(r"/mnt/my\040disk"), "/mnt/my disk");
        assert_eq!(unescape_mountinfo("/home"), "/home");
    }
}
