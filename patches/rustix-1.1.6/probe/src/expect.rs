//! Recorded deviations from POSIX, per target and file system.
//!
//! An entry does not make the behaviour correct: the probe prints it as
//! `LIMIT SYSTEM` (AROS C library or file system) or `LIMIT PORT` (rust-aros)
//! next to the POSIX answer. Anything not listed must match POSIX. Strict
//! runs fail when an entry no longer matches, in either direction.
//! Evidence: rust-aros private review notes of 2026-12-18 and 2026-12-19
//! (runs rustix-*-20261219b).

pub struct Limit {
    pub id: &'static str,
    /// "v1" (x86_64 ABIv1), "v11" (x86_64 ABIv11), "pi" (AArch64 ABIv1) or "*".
    pub abi: &'static str,
    /// "ram", "sfs", "fat" or "*".
    pub fs: &'static str,
    pub observed: &'static str,
    pub class: &'static str,
    pub note: &'static str,
}

const fn l(id: &'static str, abi: &'static str, fs: &'static str, observed: &'static str, class: &'static str, note: &'static str) -> Limit {
    Limit { id, abi, fs, observed, class, note }
}

/// First match wins: put narrower entries first. "not run" marks a check
/// that an earlier refusal makes impossible there; it is not expected.
///
/// FAT entries for "pi" and "v11" describe fat-handler builds before the
/// mainline changes of 2026-12-07 (#2573, #2578, #2579, #2585): the Pi
/// nightly 20261207 and the ABIv11 system tested. The x86_64 nightly
/// 20261208 has them and behaves like RAM Disk and SFS there.
pub const LIMITS: &[Limit] = &[
    l("mode.write_on_rdonly", "pi", "fat", "EBUSY, file unchanged", "SYSTEM", "older fat-handler: no writes through a MODE_OLDFILE handle, and the wrong error"),
    l("mode.write_on_rdonly", "v11", "fat", "EBUSY, file unchanged", "SYSTEM", "older fat-handler: no writes through a MODE_OLDFILE handle, and the wrong error"),
    l("mode.write_on_rdonly", "*", "*", "ok, file changed", "SYSTEM", "posixc write does not check the open mode"),
    l("mode.read_on_wronly", "v11", "fat", "ok 0 bytes", "SYSTEM", "read does not check the open mode; this handler returns nothing"),
    l("mode.read_on_wronly", "*", "*", "ok 4 bytes", "SYSTEM", "posixc read does not check the open mode"),
    l("open2.R.W", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.R.RW", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.W.W", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.W.RW", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.RW.W", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.RW.RW", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.R.W", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.R.RW", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.W.W", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.W.RW", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.RW.W", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open2.RW.RW", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("open.unlink", "*", "*", "EBUSY", "SYSTEM", "an open file cannot be deleted"),
    l("open.rename_source_over_existing", "*", "*", "EEXIST", "SYSTEM", "stdc rename replaces only a source it can lock"),
    l("open.rename_over_open_target", "*", "*", "EBUSY", "SYSTEM", "stdc rename deletes the target first; an open one cannot be deleted"),
    l("link.hard", "*", "*", "EPERM", "SYSTEM", "no hard links on these file systems"),
    l("link.soft", "*", "fat", "E1209", "SYSTEM", "FAT has no soft links; posixc passes DOS error 209 on as errno 1209"),
    l("rmdir.links_possible", "*", "fat", "E1209", "SYSTEM", "FAT has no soft links; posixc passes DOS error 209 on as errno 1209"),
    l("kinds.pipe_read", "v11", "*", "char, not a tty", "SYSTEM", "ABIv11 C library pipes report a character device"),
    l("kinds.pipe_write", "v11", "*", "char, not a tty", "SYSTEM", "ABIv11 C library pipes report a character device"),
    l("tempfile.reopen", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("tempfile.reopen", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("tempfile.extra_reopen", "pi", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("tempfile.extra_reopen", "v11", "fat", "EBUSY", "SYSTEM", "older fat-handler: a writer needs the only lock"),
    l("tempfile.close_with_reopen_open", "pi", "fat", "not run", "SYSTEM", "reopen is refused there"),
    l("tempfile.close_with_reopen_open", "v11", "fat", "not run", "SYSTEM", "reopen is refused there"),
    l("tempfile.drop_with_reopen_open", "pi", "fat", "not run", "SYSTEM", "reopen is refused there"),
    l("tempfile.drop_with_reopen_open", "v11", "fat", "not run", "SYSTEM", "reopen is refused there"),
    l("tempfile.close_with_reopen_open", "*", "*", "EBUSY kept", "SYSTEM", "an open file cannot be deleted"),
    l("tempfile.close_with_try_clone_open", "*", "*", "EBUSY kept", "SYSTEM", "an open file cannot be deleted"),
    l("tempfile.drop_with_reopen_open", "*", "*", "kept", "SYSTEM", "an open file cannot be deleted"),
    l("tempfile.drop_with_try_clone_open", "*", "*", "kept", "SYSTEM", "an open file cannot be deleted"),
    l("tempfile.unnamed_names", "*", "*", "1 open, 1 after", "SYSTEM", "tempfile() cannot delete the name of its open file"),
    l("persist.noclobber_new", "*", "*", "EPERM", "SYSTEM", "persist_noclobber needs a hard link"),
    l("persist.over_existing", "*", "*", "EEXIST", "SYSTEM", "rename of an open file over an existing name"),
    l("rmdir.open_file", "*", "*", "EBUSY", "SYSTEM", "an open file cannot be deleted"),
    l("net.try_clone", "*", "*", "ENOTSUP", "PORT", "libc-aros does not duplicate socket descriptors"),
];

/// Seen only when the machine runs a TCP/IP stack.
const NEEDS_NETWORK: &[&str] = &["net.try_clone"];

pub fn abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "pi"
    } else if cfg!(target_abi = "abiv1") {
        "v1"
    } else {
        "v11"
    }
}

fn applies(e: &Limit, abi: &str, fs: Option<&str>) -> bool {
    (e.abi == "*" || e.abi == abi) && (e.fs == "*" || Some(e.fs) == fs)
}

pub fn lookup(id: &str, abi: &str, fs: Option<&str>) -> Option<&'static Limit> {
    LIMITS.iter().find(|e| e.id == id && applies(e, abi, fs))
}

/// Every id with a recorded limit on this target, once.
pub fn recorded(abi: &str, fs: Option<&str>) -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = Vec::new();
    for e in LIMITS.iter().filter(|e| applies(e, abi, fs) && e.observed != "not run" && !NEEDS_NETWORK.contains(&e.id)) {
        if !ids.contains(&e.id) && lookup(e.id, abi, fs).is_some_and(|k| std::ptr::eq(k, e)) {
            ids.push(e.id);
        }
    }
    ids
}
