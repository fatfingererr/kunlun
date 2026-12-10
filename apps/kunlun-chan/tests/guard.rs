//! The window never draws what holds the trading App's update controls.

#[test]
fn the_chan_frame_never_draws_the_about_window_or_the_update_dialog() {
    let sources = [
        include_str!("../src/layout.rs"),
        include_str!("../src/app.rs"),
        include_str!("../src/ui/top_bar.rs"),
        include_str!("../src/ui/messages.rs"),
        include_str!("../src/ui/character_panel.rs"),
    ];
    for forbidden in ["about::window", "install::dialog", "status_bar::show"] {
        for source in sources {
            assert!(!source.contains(forbidden), "{forbidden} is drawn by the chan window");
        }
    }
}

/// The text of the function `name` in `source`: from its signature to the next function or the end.
fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(&format!("fn {name}"))
        .unwrap_or_else(|| panic!("no function {name}"));
    let rest = &source[start + 3..];
    let end = rest
        .find("\n    fn ")
        .or_else(|| rest.find("\n    pub fn "))
        .or_else(|| rest.find("\n    async fn "))
        .or_else(|| rest.find("\npub fn "))
        .or_else(|| rest.find("\nfn "))
        .or_else(|| rest.find("\n#[cfg(test)]"))
        .unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn every_outgoing_path_goes_through_the_redactor() {
    let runner = include_str!("../src/brain/runner.rs");
    let direct = include_str!("../src/brain/direct.rs");
    let mcp = include_str!("../src/brain/mcp.rs");
    let tools = include_str!("../src/brain/tools.rs");
    // The one place that sends a message to an agent, and the one that talks to an API.
    let runner_code = &runner[..runner.find("pub fn can_autoconnect").expect("the end of the runner")];
    assert_eq!(runner_code.matches("conn.prompt(").count(), 1);
    assert_eq!(runner_code.matches("sess.chat(").count(), 1);
    assert_eq!(runner_code.matches(".post(").count(), 0);
    assert_eq!(direct.matches(".post(").count(), 1);
    // What the program writes for the agent passes the filter: the first message, the rules in the
    // agent's folder, the system prompt the agent takes, what the agent reads.
    assert!(body_of(runner, "first_prompt").contains("redactor.scrub("));
    let turn = body_of(runner, "one_turn");
    assert!(
        turn.find("first_prompt(")
            .expect("the first message is made by first_prompt")
            < turn.find("conn.prompt(").unwrap()
    );
    assert!(body_of(runner, "connect").contains("redactor.load().scrub(&req.persona)"));
    assert!(body_of(runner, "open_session").contains("redactor.load().scrub(&ctx.req.persona)"));
    assert!(body_of(runner, "hooks").contains(".scrub(t)"));
    // The API: the system text and every tool result.
    let chat = body_of(direct, "chat");
    assert!(chat.contains("redactor.scrub(system)"));
    assert!(chat.contains("redactor.scrub(&text)"));
    // The tool server and the tools: the text of every answer and every error.
    assert!(body_of(mcp, "handle_message").contains("redactor.scrub(&text)"));
    let imp = &tools[tools.find("impl ToolSet for KunlunTools").expect("the tools' impl")..];
    assert!(imp.contains("redactor.scrub_json(&mut value)"));
    assert!(imp.contains("redactor.scrub(&e.to_string())"));
}

#[test]
fn the_tools_have_no_way_to_trade() {
    let tools = include_str!("../src/brain/tools.rs");
    let snapshot = include_str!("../src/brain/snapshot.rs");
    for source in [tools, snapshot] {
        for forbidden in ["send_order", "cancel_order", "amend", "session()", "Session"] {
            let code = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
            assert!(!code.contains(forbidden), "{forbidden} in the tools");
        }
    }
}

/// Every Rust file below `dir`, with its path relative to the crate's `src`.
fn sources(dir: &std::path::Path, base: &std::path::Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("the source folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, base, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.push((name, std::fs::read_to_string(&path).expect("a source file")));
        }
    }
}

#[test]
fn only_the_executor_sends_orders() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &src, &mut files);
    assert!(files.len() > 50, "the source files were found");
    let calls = [
        "new_order(",
        "on_order_sent(",
        "on_request_sent(",
        "send_order(",
        "send_cancel(",
        "send_replace(",
        ".session().cancel(",
        ".cancel(order",
    ];
    for (name, text) in &files {
        if name == "chan/executor.rs" {
            continue;
        }
        // The code of the file, not its tests.
        let code = &text[..text.find("#[cfg(test)]").unwrap_or(text.len())];
        for call in calls {
            assert!(
                !code.contains(call),
                "{call} in {name}: orders go out through the executor only"
            );
        }
    }
    // The executor itself sends through the sink, in this file alone.
    let executor = files
        .iter()
        .find(|(n, _)| n == "chan/executor.rs")
        .expect("the executor")
        .1
        .as_str();
    assert!(executor.contains("session.new_order(req.clone())"));
    assert!(executor.contains("session.cancel(order_id)"));
}

#[test]
fn the_sound_dependency_is_optional_and_off_by_default() {
    let manifest = include_str!("../Cargo.toml");
    let features = manifest
        .split("[features]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("the manifest has a features table");
    assert!(
        features.contains("default = []"),
        "no feature is on by default: {features}"
    );
    assert!(features.contains("sound = [\"dep:rodio\"]"));
    let line = manifest
        .lines()
        .find(|l| l.starts_with("rodio"))
        .expect("the manifest names the audio crate");
    assert!(
        line.contains("optional = true") && line.contains("default-features = false"),
        "{line}"
    );
    // The trading App takes no part of it.
    let app = include_str!("../../kunlun-trading-app/Cargo.toml");
    assert!(!app.contains("rodio") && !app.contains("cpal"));
}

#[test]
fn the_trading_app_hooks_are_filled_by_the_window_alone() {
    // The trading App's own start-up never sets the hooks; kunlun-chan sets them in one place.
    let main = include_str!("../../kunlun-trading-app/src/main.rs");
    assert!(!main.contains("chart_extra") && !main.contains("row_marks") && !main.contains("chart_objects"));
    let app = include_str!("../src/app.rs");
    assert_eq!(app.matches("chart_extra.set(").count(), 1);
    assert_eq!(app.matches("row_marks.set(").count(), 1);
    assert_eq!(app.matches("chart_objects.set(").count(), 1);
}

/// The text of `source` before its tests.
fn code_of(source: &str) -> &str {
    source.split("#[cfg(test)]").next().unwrap_or(source)
}

#[test]
fn the_drawings_file_is_named_and_written_by_the_workspace_and_the_state_alone() {
    let others = [
        ("app.rs", include_str!("../src/app.rs")),
        ("layout.rs", include_str!("../src/layout.rs")),
        ("chan/drawings.rs", include_str!("../src/chan/drawings.rs")),
        ("chan/drawings_file.rs", include_str!("../src/chan/drawings_file.rs")),
        ("ui/drawing_dialog.rs", include_str!("../src/ui/drawing_dialog.rs")),
        ("ui/drawing_list.rs", include_str!("../src/ui/drawing_list.rs")),
        ("ui/drawing_menu.rs", include_str!("../src/ui/drawing_menu.rs")),
        ("ui/character_panel.rs", include_str!("../src/ui/character_panel.rs")),
    ];
    for (name, source) in others {
        let code = code_of(source);
        assert!(!code.contains("\"drawings.json"), "{name} names the file itself");
        assert!(
            !code.contains("WorkFile::Drawings") && !code.contains(".to_json("),
            "{name} reads or writes the drawings file; the state does"
        );
        if name.contains("drawing") {
            assert!(!code.contains("std::fs"), "{name} touches the disk");
        }
    }
    let state = code_of(include_str!("../src/chan/mod.rs"));
    assert!(state.contains("WorkFile::Drawings"));
    assert_eq!(state.matches("self.drawings.to_json()").count(), 1);
    assert!(code_of(include_str!("../src/workspace.rs")).contains("\"drawings.json\""));
}

#[test]
fn only_the_window_and_the_properties_window_set_the_preview_of_the_chart() {
    let app = code_of(include_str!("../src/app.rs"));
    let dialog = code_of(include_str!("../src/ui/drawing_dialog.rs"));
    assert_eq!(app.matches("chart_objects.set_preview(").count(), 1);
    assert_eq!(dialog.matches("chart_objects.set_preview(").count(), 3);
    for (name, source) in [
        ("layout.rs", include_str!("../src/layout.rs")),
        ("ui/drawing_list.rs", include_str!("../src/ui/drawing_list.rs")),
        ("ui/drawing_menu.rs", include_str!("../src/ui/drawing_menu.rs")),
        ("ui/draw_tools.rs", include_str!("../src/ui/draw_tools.rs")),
        ("chan/drawings.rs", include_str!("../src/chan/drawings.rs")),
    ] {
        assert!(!code_of(source).contains("set_preview("), "{name} sets the preview");
    }
}

#[test]
fn the_keys_of_the_drawings_are_taken_in_the_window_and_never_while_a_field_has_the_keyboard() {
    let app = code_of(include_str!("../src/app.rs"));
    let keys = body_of(app, "drawing_keys");
    assert!(keys.contains("wants_keyboard_input()"));
    let typing_guard = keys.find("if typing {").expect("a guard for typing");
    for key in ["Key::Delete", "Key::Z"] {
        assert!(
            keys.find(key).expect(key) > typing_guard,
            "{key} is read after the guard"
        );
    }
}

#[test]
fn her_drawing_tools_reach_the_drawings_as_her_through_the_one_window_entry() {
    let tools = code_of(include_str!("../src/chan/drawing_tools.rs"));
    // She is the actor of every command the tools make, and no tool can lock or unlock.
    assert!(tools.contains("Actor::Chan"));
    assert!(!tools.contains("Actor::Player"), "her tools act as the player");
    assert!(!tools.contains("locked: Some"), "her tools lock or unlock");
    // The tools of the brain only forward a name and arguments: they know nothing of the store.
    let brain = code_of(include_str!("../src/brain/tools.rs"));
    assert!(!brain.contains("DrawingStore") && !brain.contains("chan::drawings"));
    // The request is made in the brain's tools and answered in the window's thread, nowhere else,
    // and the tools are run in that one place.
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &src, &mut files);
    for (name, text) in &files {
        let code = code_of(text);
        let allowed = |names: &[&str]| names.contains(&name.as_str());
        if code.contains("ToolRequest::Drawings") {
            assert!(
                allowed(&["brain/tools.rs", "chan/toolreq.rs", "brain/flow_tests.rs"]),
                "{name} handles drawing requests"
            );
        }
        if code.contains("drawing_tools::run(") {
            assert!(
                allowed(&["chan/toolreq.rs", "brain/flow_tests.rs"]),
                "{name} runs her drawing tools"
            );
        }
    }
    // What she did is told to the player in the messages and the journal, in that place alone.
    let request = body_of(code_of(include_str!("../src/chan/toolreq.rs")), "answer_drawings");
    assert!(request.contains("Speaker::Chan") && request.contains("journal::append("));
    assert!(request.contains("drawing_tools::run("));
}

#[test]
fn the_explanation_rules_are_pure_and_only_the_workspace_names_and_writes_their_files() {
    let pure = [
        ("check.rs", include_str!("../src/chan/explain/check.rs")),
        ("local.rs", include_str!("../src/chan/explain/local.rs")),
        ("mention.rs", include_str!("../src/chan/explain/mention.rs")),
        ("mod.rs", include_str!("../src/chan/explain/mod.rs")),
        ("player.rs", include_str!("../src/chan/explain/player.rs")),
        ("prompt.rs", include_str!("../src/chan/explain/prompt.rs")),
        ("scene.rs", include_str!("../src/chan/explain/scene.rs")),
        ("script.rs", include_str!("../src/chan/explain/script.rs")),
        ("sheet.rs", include_str!("../src/chan/explain/sheet.rs")),
        ("words.rs", include_str!("../src/chan/explain/words.rs")),
    ];
    for (name, source) in pure {
        let code = code_of(source);
        for forbidden in [
            "egui::",
            "eframe",
            "TradingApp",
            "std::fs",
            "Instant::now",
            "SystemTime",
            "now_us()",
            "\"explains",
        ] {
            assert!(!code.contains(forbidden), "chan/explain/{name} uses {forbidden}");
        }
    }
    // The scenes are read and written through the workspace, which names the folder and the files.
    assert!(code_of(include_str!("../src/chan/explain/scene.rs")).contains("WorkFile::Explain("));
    assert!(code_of(include_str!("../src/workspace.rs")).contains("\"explains\""));
    // The drawings of a scene are written in the form the drawings file owns.
    assert!(code_of(include_str!("../src/chan/explain/scene.rs")).contains("drawings_file::"));
}

#[test]
fn the_stage_alone_puts_the_order_form_away_and_nothing_of_an_explanation_sends_an_order() {
    let stage = code_of(include_str!("../src/explain_stage.rs"));
    // The form is emptied and its symbol set in one place, and the stage knows no way to send.
    assert_eq!(stage.matches("form.price.clear()").count(), 1);
    assert_eq!(stage.matches("form.qty.clear()").count(), 1);
    assert_eq!(stage.matches("form.set_symbol(").count(), 1);
    // The names of the whole instrument book are gathered once for an explanation, not every frame.
    assert_eq!(stage.matches("= vocabulary(app)").count(), 1);
    assert!(body_of(stage, "names_of").contains("= vocabulary(app)"));
    for forbidden in [
        "send_order",
        "new_order",
        ".session()",
        "AppSink",
        "executor",
        "std::fs",
        "WorkFile::",
    ] {
        assert!(!stage.contains(forbidden), "explain_stage.rs uses {forbidden}");
    }
    // Nothing else of the explanation reaches into the form.
    for (name, source) in [
        ("ui/explain_bubble.rs", include_str!("../src/ui/explain_bubble.rs")),
        ("ui/chat_panel.rs", include_str!("../src/ui/chat_panel.rs")),
        ("ui/drawing_list.rs", include_str!("../src/ui/drawing_list.rs")),
        ("ui/drawing_menu.rs", include_str!("../src/ui/drawing_menu.rs")),
        ("ui/drawing_delete.rs", include_str!("../src/ui/drawing_delete.rs")),
    ] {
        assert!(
            !code_of(source).contains("order_form"),
            "{name} reaches into the order form"
        );
    }
}
