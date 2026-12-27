// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for the external copy and preview programs (`external.rs`): copies and moves, and
//! Space, go to the program the settings name, started through the shell's launcher (the fake one
//! here records it). The copy line runs under the Custom copy handler
//! (`copy_handler.rs`), as a settings file with only the line loads.

use super::*;
use crate::copy_handler::CopyHandler;
use crate::settings::SettingsStore;

fn set_programs(cx: &mut VisualTestContext, copy: &str, preview: &str) {
    let (copy, preview) = (copy.to_owned(), preview.to_owned());
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.external_copy = copy;
                    st.copy_handler = CopyHandler::Custom;
                    st.external_preview = preview;
                },
                cx,
            );
        });
    });
}

fn runs(shell: &FakeShell) -> Vec<(PathBuf, String)> {
    shell.program_runs.lock().clone()
}

/// Waits until the fake shell has started `n` programs.
fn wait_runs(cx: &mut VisualTestContext, shell: &FakeShell, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while shell.program_runs.lock().len() < n && Instant::now() < deadline {
        cx.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(shell.program_runs.lock().len(), n, "programs started");
}

/// Copies (or cuts) `a.txt` in `C:\q` and pastes it into `C:\q2`, then waits for the job to end.
fn paste_one(view: &Entity<Explorer>, cx: &mut VisualTestContext, shell: &FakeShell, cut: bool) {
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(r"C:\q"), NavKind::New, cx);
    });
    wait_until(cx, view, "load q", loaded(r"C:\q"));
    cx.simulate_keystrokes(if cut { "home ctrl-x" } else { "home ctrl-c" });
    wait_shell("put on clipboard", || {
        shell.clipboard().is_some_and(|c| c.cut == cut)
    });
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(r"C:\q2"), NavKind::New, cx);
    });
    wait_until(cx, view, "load q2", loaded(r"C:\q2"));
    let started = (shell.ops().len(), runs(shell).len());
    view.update(cx, |v, _| v.notice.text = None);
    cx.simulate_keystrokes("ctrl-v");
    wait_until(cx, view, "paste done", |v| {
        // Done, handed off, or refused with a notice (a handler that
        // can't take it copies nothing and says so).
        v.running.count() == 0
            && ((shell.ops().len(), runs(shell).len()) != started || v.notice.text.is_some())
    });
}

/// With an external copy program set (the Custom handler), a paste starts it with the filled-in
/// command line instead of copying in Arke; a move goes to it only when its arguments have
/// `{op}`, and a setting that can't be used refuses with a message and copies nothing — never a
/// silent NAVIX copy instead.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn copies_go_to_the_external_copy_program_when_set(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a.txt", 1)]);
    fs.insert_dir(r"C:\q2", vec![]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));
    let program = PathBuf::from(r"C:\Tools\copier.exe");

    set_programs(cx, r#""C:\Tools\copier.exe" {op} {sources} {dest}"#, "");
    paste_one(&view, cx, &shell, false);
    assert_eq!(
        runs(&shell),
        [(program.clone(), r#"Copy "C:\q\a.txt" "C:\q2""#.to_owned())]
    );
    assert!(shell.ops().is_empty(), "Arke didn't copy it as well");
    paste_one(&view, cx, &shell, true);
    assert_eq!(
        runs(&shell)[1],
        (program.clone(), r#"Move "C:\q\a.txt" "C:\q2""#.to_owned())
    );
    assert!(shell.ops().is_empty());

    // Without `{op}` the program couldn't tell a move from a copy: Arke moves.
    set_programs(cx, r"C:\Tools\copier.exe /y", "");
    paste_one(&view, cx, &shell, true);
    assert_eq!(
        shell.ops(),
        [FileOp::Move {
            sources: vec![PathBuf::from(r"C:\q\a.txt")],
            dest: PathBuf::from(r"C:\q2"),
        }]
    );
    paste_one(&view, cx, &shell, false);
    assert_eq!(
        runs(&shell)[2],
        (program, r#"/y "C:\q\a.txt" "C:\q2""#.to_owned()),
        "copies still go"
    );

    // A placeholder it doesn't know: refused with a message, nothing
    // copied by anyone.
    set_programs(cx, r"C:\Tools\copier.exe {bogus}", "");
    paste_one(&view, cx, &shell, false);
    assert_eq!(runs(&shell).len(), 3);
    assert_eq!(shell.ops().len(), 1, "no silent NAVIX copy either");
    let notice = view
        .update(cx, |v, _| v.notice.text.clone())
        .expect("the refusal is shown");
    assert!(notice.contains("Nothing was copied"), "{notice}");

    // Line cleared: Custom with nothing set is off, Arke copies.
    set_programs(cx, "", "");
    paste_one(&view, cx, &shell, false);
    assert_eq!(runs(&shell).len(), 3);
    assert_eq!(shell.ops().len(), 2);
}

/// With the setting empty Space opens Arke's Quick Look; set, Space starts the program with the
/// item every time (it toggles its own preview, so Space again closes it), and Arke's stays
/// closed.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn space_goes_to_the_external_preview_program_when_set(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a b.txt", 10)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));

    cx.simulate_keystrokes("down space");
    assert!(
        view.update(cx, |v, _| v.quick_look.open),
        "off: Arke's Quick Look"
    );
    cx.simulate_keystrokes("space");
    assert!(!view.update(cx, |v, _| v.quick_look.open));
    cx.run_until_parked();
    assert!(runs(&shell).is_empty());

    let exe = r"C:\Users\u\AppData\Local\Programs\QuickLook\QuickLook.exe";
    set_programs(cx, "", &format!("\"{exe}\" {{file}}"));
    cx.simulate_keystrokes("space");
    assert!(!view.update(cx, |v, _| v.quick_look.open), "on: not Arke's");
    wait_runs(cx, &shell, 1);
    let run = (PathBuf::from(exe), r#""C:\q\a b.txt""#.to_owned());
    assert_eq!(runs(&shell), std::slice::from_ref(&run));
    cx.simulate_keystrokes("space");
    wait_runs(cx, &shell, 2);
    assert_eq!(runs(&shell), [run.clone(), run]);
    assert!(!view.update(cx, |v, _| v.quick_look.open));
}

/// A preview program that can't be started (its exe is gone) or a setting that can't be read:
/// Space opens Arke's Quick Look instead, with no error shown.
#[gpui::test]
fn space_falls_back_to_quick_look_when_the_preview_program_fails(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a.txt", 10)]);
    let shell = Arc::new(FakeShell::default());
    shell.program_fails.store(true, Ordering::Relaxed);
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));

    set_programs(cx, "", r"C:\Gone\viewer.exe {file}");
    cx.simulate_keystrokes("down space");
    wait_runs(cx, &shell, 1);
    wait_until(cx, &view, "Quick Look opened", |v| v.quick_look.open);
    view.update(cx, |v, _| {
        assert_eq!(v.error, None);
        assert_eq!(v.notice.text, None);
    });
    // Space again closes it, as always.
    cx.simulate_keystrokes("space");
    assert!(!view.update(cx, |v, _| v.quick_look.open));

    // A placeholder the setting doesn't have: Quick Look right away, nothing started.
    set_programs(cx, "", r"C:\Tools\viewer.exe {bogus}");
    cx.simulate_keystrokes("space");
    assert!(view.update(cx, |v, _| v.quick_look.open));
    cx.run_until_parked();
    assert_eq!(runs(&shell).len(), 1);
}

/// Waits until the fake shell has had `n` lines written to named pipes.
fn wait_pipe_writes(cx: &mut VisualTestContext, shell: &FakeShell, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while shell.pipe_writes.lock().len() < n && Instant::now() < deadline {
        cx.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(shell.pipe_writes.lock().len(), n, "pipe writes");
}

const PIPE_LINE: &str = r"pipe:\\.\pipe\arke-test-tool Toggle|{file}";

/// The pipe form of the preview setting writes one line to the pipe, as the item's path, and
/// starts nothing; Space again writes again (the program toggles).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn space_writes_to_the_preview_pipe_without_starting_a_program(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a b.txt", 10)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));

    set_programs(
        cx,
        "",
        &format!(r#"{PIPE_LINE} || "C:\Gone\viewer.exe" {{file}}"#),
    );
    cx.simulate_keystrokes("down space");
    wait_pipe_writes(cx, &shell, 1);
    let line = (
        r"\\.\pipe\arke-test-tool".to_owned(),
        "Toggle|C:\\q\\a b.txt\r\n".to_owned(),
    );
    assert_eq!(
        shell.pipe_writes.lock().clone(),
        std::slice::from_ref(&line)
    );
    cx.simulate_keystrokes("space");
    wait_pipe_writes(cx, &shell, 2);
    assert_eq!(shell.pipe_writes.lock().clone(), [line.clone(), line]);
    cx.run_until_parked();
    assert!(runs(&shell).is_empty(), "the pipe was there");
    assert!(!view.update(cx, |v, _| v.quick_look.open), "not Arke's");
}

/// No pipe (the program isn't running): its fallback command line starts it, and without one
/// Arke's Quick Look opens, as for a program that doesn't start.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn space_starts_the_fallback_when_the_pipe_is_missing(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a b.txt", 10)]);
    let shell = Arc::new(FakeShell::default());
    shell.pipe_missing.store(true, Ordering::Relaxed);
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));

    let exe = r"C:\Tools\viewer.exe";
    set_programs(cx, "", &format!(r#"{PIPE_LINE} || "{exe}" {{file}}"#));
    cx.simulate_keystrokes("down space");
    wait_runs(cx, &shell, 1);
    assert_eq!(
        shell.pipe_writes.lock().len(),
        1,
        "the pipe was tried first"
    );
    assert_eq!(
        runs(&shell),
        [(PathBuf::from(exe), r#""C:\q\a b.txt""#.to_owned())]
    );
    cx.run_until_parked();
    assert!(
        !view.update(cx, |v, _| v.quick_look.open),
        "the program took it"
    );

    // Pipe alone: nothing to start, so Quick Look.
    set_programs(cx, "", PIPE_LINE);
    cx.simulate_keystrokes("space");
    wait_pipe_writes(cx, &shell, 2);
    wait_until(cx, &view, "Quick Look opened", |v| v.quick_look.open);
    assert_eq!(runs(&shell).len(), 1, "no program to start");
    view.update(cx, |v, _| {
        assert_eq!(v.error, None);
        assert_eq!(v.notice.text, None);
    });
}

fn set_switch(cx: &mut VisualTestContext, message: &str) {
    let message = message.to_owned();
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.external_preview_switch = message, cx);
        });
    });
}

/// Lets the pause after a selection change run out (and what it sends be written).
fn rest(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
}

/// With a message on selection change set, moving the selection while the external preview is
/// open writes it to the pipe, once the selection rests (arrowing through several items sends
/// the last one); nothing is sent with the message empty or once Space closed the preview (#145).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn the_selection_change_is_told_to_the_open_preview_program(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        r"C:\q",
        vec![file("a.txt", 1), file("b.txt", 1), file("c.txt", 1)],
    );
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));
    let writes = || shell.pipe_writes.lock().clone();
    let line = |text: &str| (r"\\.\pipe\arke-test-tool".to_owned(), text.to_owned());

    // Not open yet: moving tells nothing, whatever the message.
    set_programs(cx, "", PIPE_LINE);
    set_switch(cx, "Switch|{file}");
    cx.simulate_keystrokes("down");
    rest(cx);
    assert!(writes().is_empty(), "the preview isn't open");

    // Open, with the message empty: nothing is sent when it moves.
    set_switch(cx, "");
    cx.simulate_keystrokes("space");
    wait_pipe_writes(cx, &shell, 1);
    cx.simulate_keystrokes("down");
    rest(cx);
    assert_eq!(writes().len(), 1, "no message set");

    // Set: two quick moves send one message, for where the selection came to rest.
    set_switch(cx, "Switch|{file}");
    cx.simulate_keystrokes("up down down");
    rest(cx);
    assert_eq!(
        writes(),
        [
            line("Toggle|C:\\q\\a.txt\r\n"),
            line("Switch|C:\\q\\c.txt\r\n")
        ]
    );
    // Back where the program shows it: nothing to tell.
    cx.simulate_keystrokes("up down");
    rest(cx);
    assert_eq!(writes().len(), 2);

    // Space closes the program's preview; moving then tells nothing.
    cx.simulate_keystrokes("space");
    wait_pipe_writes(cx, &shell, 3);
    cx.simulate_keystrokes("up");
    rest(cx);
    assert_eq!(writes().len(), 3, "the preview is closed");
}

fn set_preview_handler(
    cx: &mut VisualTestContext,
    handler: crate::preview_handler::PreviewHandler,
) {
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.preview_handler = handler, cx);
        });
    });
}

/// Waits until the fake shell has had `n` Seer requests.
fn wait_seer_requests(cx: &mut VisualTestContext, shell: &FakeShell, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while shell.seer_requests.lock().len() < n && Instant::now() < deadline {
        cx.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(shell.seer_requests.lock().len(), n, "Seer requests");
}

fn seer_methods(shell: &FakeShell) -> Vec<String> {
    shell
        .seer_requests
        .lock()
        .iter()
        .map(|request| {
            serde_json::from_str::<serde_json::Value>(request)
                .ok()
                .and_then(|v| v.get("method")?.as_str().map(str::to_owned))
                .unwrap_or_default()
        })
        .collect()
}

/// With Seer chosen, Space probes `seer.getInfo` then toggles
/// `seer.preview.open` on the selected item; moving the selection switches
/// it (state checked first, `noop` so it can't toggle shut); Esc closes it
/// with `seer.preview.close`. NAVIX's own Quick Look stays shut throughout.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn space_goes_to_seer_when_chosen(cx: &mut TestAppContext) {
    use crate::preview_handler::PreviewHandler;
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a.txt", 1), file("b.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));
    set_preview_handler(cx, PreviewHandler::Seer);

    cx.simulate_keystrokes("down space");
    wait_seer_requests(cx, &shell, 2);
    assert_eq!(seer_methods(&shell), ["seer.getInfo", "seer.preview.open"]);
    let open = shell.seer_requests.lock()[1].clone();
    assert!(open.contains(r#""path":"C:\\q\\a.txt""#), "{open}");
    assert!(open.contains(r#""ifAlreadyOpen":"toggle""#), "{open}");
    assert!(!view.update(cx, |v, _| v.quick_look.open), "not NAVIX's");

    // The selection rests on b.txt: getInfo, getState, open with noop.
    cx.simulate_keystrokes("down");
    rest(cx);
    wait_seer_requests(cx, &shell, 5);
    assert_eq!(
        seer_methods(&shell)[2..],
        ["seer.getInfo", "seer.preview.getState", "seer.preview.open"]
    );
    let switch = shell.seer_requests.lock()[4].clone();
    assert!(switch.contains(r#""path":"C:\\q\\b.txt""#), "{switch}");
    assert!(switch.contains(r#""ifAlreadyOpen":"noop""#), "{switch}");

    // Esc closes Seer's preview; the selection stays where it was.
    cx.simulate_keystrokes("escape");
    wait_seer_requests(cx, &shell, 7);
    assert_eq!(
        seer_methods(&shell)[5..],
        ["seer.getInfo", "seer.preview.close"]
    );
    cx.simulate_keystrokes("down");
    rest(cx);
    assert_eq!(shell.seer_requests.lock().len(), 7, "closed: no switch");
}

/// Seer's licence gate (-32009) is shown, not swallowed: the built-in
/// preview opens instead and the notice names the licence.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn seers_licence_gate_falls_back_with_a_notice(cx: &mut TestAppContext) {
    use crate::preview_handler::PreviewHandler;
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    shell.seer_replies.lock().insert(
        "seer.preview.open".to_owned(),
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32009,"message":"LICENSE_EXPIRED"}}"#
            .to_owned(),
    );
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));
    set_preview_handler(cx, PreviewHandler::Seer);

    cx.simulate_keystrokes("down space");
    wait_until(cx, &view, "built-in preview opened", |v| v.quick_look.open);
    view.update(cx, |v, _| {
        let notice = v.notice.text.clone().unwrap_or_default();
        assert!(notice.contains("licence has expired"), "{notice}");
    });
}

/// `preview_spacebar` off, or the `preview_tools` feature off: Space opens
/// nothing, whichever handler is chosen.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn space_preview_off_opens_nothing(cx: &mut TestAppContext) {
    use crate::preview_handler::PreviewHandler;
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));
    set_preview_handler(cx, PreviewHandler::Seer);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.preview_spacebar = false, cx);
        });
    });
    cx.simulate_keystrokes("down space");
    cx.run_until_parked();
    assert!(!view.update(cx, |v, _| v.quick_look.open));
    assert!(shell.seer_requests.lock().is_empty());

    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.preview_spacebar = true;
                    st.navix_features.set("preview_tools", false);
                },
                cx,
            );
        });
    });
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert!(!view.update(cx, |v, _| v.quick_look.open));
    assert!(shell.seer_requests.lock().is_empty());
}

/// With QuickLook chosen, Space writes Toggle to its pipe, the selection
/// moving writes Switch, and Esc writes Toggle on the item it shows.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn space_goes_to_quicklook_when_chosen(cx: &mut TestAppContext) {
    use crate::preview_handler::PreviewHandler;
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\q", vec![file("a.txt", 1), file("b.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\q");
    wait_until(cx, &view, "load", loaded(r"C:\q"));
    set_preview_handler(cx, PreviewHandler::QuickLook);

    cx.simulate_keystrokes("down space");
    wait_pipe_writes(cx, &shell, 1);
    {
        let writes = shell.pipe_writes.lock();
        assert!(
            writes[0].0.contains(r"QuickLook.App.Pipe."),
            "{}",
            writes[0].0
        );
        assert_eq!(
            writes[0].1,
            "QuickLook.App.PipeMessages.Toggle|C:\\q\\a.txt\r\n"
        );
    }
    assert!(!view.update(cx, |v, _| v.quick_look.open), "not NAVIX's");

    cx.simulate_keystrokes("down");
    rest(cx);
    wait_pipe_writes(cx, &shell, 2);
    assert_eq!(
        shell.pipe_writes.lock()[1].1,
        "QuickLook.App.PipeMessages.Switch|C:\\q\\b.txt\r\n"
    );

    cx.simulate_keystrokes("escape");
    wait_pipe_writes(cx, &shell, 3);
    assert_eq!(
        shell.pipe_writes.lock()[2].1,
        "QuickLook.App.PipeMessages.Toggle|C:\\q\\b.txt\r\n",
        "Esc toggles the item it shows, closing it"
    );
}
