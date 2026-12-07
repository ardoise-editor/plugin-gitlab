//! The panel, drawn from the state as the Git panel is: a toolbar (the
//! project, the views, refresh), then the view: a list at the left, what is
//! picked in it at the right. The diff of a merge request is in the panel.

use ardoise_plugin::protocol::DiffMode;
use ardoise_plugin::ui::*;

use crate::api::{
    Bridge, Discussion, Edited, FileDiff, Job, MergeRequest, NewMergeRequest, Pipeline, Release,
    User,
};
use crate::state::{
    relative_date, Link, Part, ReleaseForm, Run, Shown, Spot, State, Tab, FILTERS, SCOPES,
};

/// The share of the panel the list at the left takes, as in the Git panel.
const LIST_SHARE: f32 = 0.28;

/// The most pipelines listed under a merge request.
const MAX_PIPELINES: usize = 10;

fn muted(said: impl Into<String>) -> Node {
    text(said.into()).style(TextStyle::Muted)
}

/// A small title over a part: grey capitals.
fn caption(said: impl Into<String>) -> Node {
    text(said.into()).style(TextStyle::Caption)
}

/// A square button with a picto, its label as tooltip.
fn icon(label: impl Into<String>, action: impl Into<String>, picto: &str, enabled: bool) -> Node {
    button(label, action)
        .icon(picto)
        .button_style(ButtonStyle::Ghost)
        .enabled(enabled)
}

/// A button with a picto and its label.
fn labelled(
    label: impl Into<String>,
    action: impl Into<String>,
    picto: &str,
    enabled: bool,
) -> Node {
    button(label, action)
        .icon(picto)
        .with_label()
        .enabled(enabled)
}

/// A name cut to leave room for the pill at the end of its row.
fn short(name: &str) -> String {
    const MOST: usize = 26;
    if name.chars().count() <= MOST {
        return name.to_string();
    }
    name.chars().take(MOST - 1).chain(['…']).collect()
}

pub fn filter_label(filter: &str) -> String {
    match filter {
        "opened" => t!("gl.state_opened"),
        "merged" => t!("gl.state_merged"),
        "closed" => t!("gl.state_closed"),
        "everyone" => t!("gl.scope_everyone"),
        "mine" => t!("gl.scope_mine"),
        "review" => t!("gl.scope_review"),
        _ => t!("gl.state_all"),
    }
    .to_string()
}

/// The state of one merge request, as a pill.
fn state_badge(m: &MergeRequest) -> Node {
    let (label, tone) = match m.state.as_str() {
        "merged" => (t!("gl.is_merged"), Tone::Info),
        "closed" => (t!("gl.is_closed"), Tone::Quiet),
        _ if m.draft => (t!("gl.mr_draft"), Tone::Quiet),
        _ => (t!("gl.is_opened"), Tone::Good),
    };
    badge(label.to_string(), tone)
}

/// How a pipeline or a job went, in words and as a color.
fn status_of(status: &str) -> (String, Tone) {
    let (said, tone) = match status {
        "success" => (t!("gl.st_success"), Tone::Good),
        "failed" => (t!("gl.st_failed"), Tone::Warn),
        "running" => (t!("gl.st_running"), Tone::Info),
        "canceled" | "canceling" => (t!("gl.st_canceled"), Tone::Quiet),
        "skipped" => (t!("gl.st_skipped"), Tone::Quiet),
        "manual" => (t!("gl.st_manual"), Tone::Accent),
        "created" | "waiting_for_resource" | "preparing" | "pending" | "scheduled" => {
            (t!("gl.st_pending"), Tone::Quiet)
        }
        other => return (other.to_string(), Tone::Quiet),
    };
    (said.to_string(), tone)
}

fn status_badge(status: &str) -> Node {
    let (said, tone) = status_of(status);
    badge(said, tone)
}

/// Why a merge request can't be merged yet, as GitLab names it (none: it can,
/// or a pill says it already).
fn blocked(status: &str) -> Option<String> {
    let said = match status {
        "mergeable" | "conflict" | "draft_status" | "not_open" => return None,
        "not_approved" => t!("gl.ms_not_approved"),
        "requested_changes" => t!("gl.ms_requested_changes"),
        "ci_must_pass" => t!("gl.ms_ci_must_pass"),
        "ci_still_running" => t!("gl.ms_ci_still_running"),
        "discussions_not_resolved" => t!("gl.ms_discussions"),
        "need_rebase" => t!("gl.ms_need_rebase"),
        "checking" | "unchecked" | "preparing" | "approvals_syncing" => t!("gl.ms_checking"),
        other => return Some(t!("gl.merge_status", status = other).to_string()),
    };
    Some(said.to_string())
}

pub fn panel(state: &State) -> Node {
    let Some(checkout) = &state.checkout else {
        return column([muted(t!("gl.no_project").to_string())]).padding(8.0);
    };
    let host = &checkout.project.host;
    let mut body = vec![toolbar(state, &checkout.project.path)];
    if state.busy {
        body.push(muted(t!("gl.busy").to_string()));
    }
    if let Some((said, error)) = &state.notice {
        body.push(
            row([
                text(said.clone()).style(if *error {
                    TextStyle::Error
                } else {
                    TextStyle::Muted
                }),
                Node::Fill,
                icon(t!("gl.dismiss").to_string(), "dismiss", "x", true),
            ])
            .spacing(6.0),
        );
    }
    body.push(separator());
    body.push(match &state.link {
        Link::Checking => muted(t!("gl.checking").to_string()),
        Link::Elsewhere => elsewhere(host),
        Link::NoToken => connect(state, host, None),
        Link::Failed(error) => connect(state, host, Some(error)),
        Link::Unreachable(error) => unreachable(host, error),
        Link::Ready(_) => match state.tab {
            Tab::MergeRequests => requests_view(state),
            Tab::Pipelines => pipelines_view(state),
            Tab::Tags => tags_view(state),
        },
    });
    column(body).spacing(6.0).padding(8.0)
}

// ─── The toolbar ────────────────────────────────────────────────────────────

/// The projects open in the editor, to look at another one (those that are
/// not on a GitLab can't be), then what is done with the one on show.
fn project_menu(state: &State) -> Vec<MenuItem> {
    let mut menu = Vec::new();
    if state.projects.len() > 1 {
        let current = state.checkout.as_ref().map(|c| &c.root);
        for (folder, checkout) in &state.projects {
            let name = folder.file_name().unwrap_or(folder.as_os_str());
            let name = name.to_string_lossy();
            let (label, usable) = match checkout {
                None => (t!("gl.project_no_remote", name = name).to_string(), false),
                Some(c) if crate::remote::elsewhere(&c.project.host) => {
                    (format!("{name} — {}", c.project.host), false)
                }
                Some(_) => (name.to_string(), true),
            };
            let shown = checkout.as_ref().is_some_and(|c| Some(&c.root) == current);
            menu.push(
                MenuItem::new(label, format!("project:open:{}", folder.to_string_lossy()))
                    .icon(if shown { "check" } else { "folder" })
                    .enabled(usable),
            );
        }
        menu.push(MenuItem::separator());
    }
    // A fork, or the project it is of: which one is looked at.
    let choices = state.choices();
    if choices.len() > 1 {
        let current = state.checkout.as_ref().map(|c| &c.project.path);
        menu.extend(choices.iter().map(|p| {
            MenuItem::new(p.path.clone(), format!("project:as:{}", p.path)).icon(
                if Some(&p.path) == current {
                    "check"
                } else {
                    "git-fork"
                },
            )
        }));
        menu.push(MenuItem::separator());
    }
    menu.extend([
        MenuItem::new(t!("gl.browse").to_string(), "project:browse").icon("external-link"),
        MenuItem::new(t!("gl.copy_project").to_string(), "project:link").icon("link"),
        MenuItem::separator(),
        MenuItem::new(t!("gl.plugin_settings").to_string(), "settings:open").icon("settings"),
    ]);
    menu
}

fn toolbar(state: &State, project: &str) -> Node {
    let ready = matches!(state.link, Link::Ready(_));
    let view = |label: String, action: &str, picto: &str, this: Tab, count: usize| {
        let mut b = button(label, action)
            .icon(picto)
            .with_label()
            .button_style(ButtonStyle::Ghost)
            .active(ready && state.tab == this)
            .enabled(ready);
        if count > 0 {
            b = b.count(count.to_string(), Tone::Quiet);
        }
        b
    };
    // Only those still open are counted: what there is to do.
    let open = state
        .requests
        .as_ref()
        .filter(|_| FILTERS[state.filter] == "opened")
        .map_or(0, Vec::len);
    row([
        button(project, "")
            .icon("folder-git-2")
            .with_label()
            .dropdown(project_menu(state)),
        divider(),
        group([
            view(
                t!("gl.tab_mrs").to_string(),
                "tab:mrs",
                "git-pull-request",
                Tab::MergeRequests,
                open,
            ),
            view(
                t!("gl.tab_pipelines").to_string(),
                "tab:pipelines",
                "play",
                Tab::Pipelines,
                0,
            ),
            view(
                t!("gl.tab_tags").to_string(),
                "tab:tags",
                "tag",
                Tab::Tags,
                0,
            ),
        ]),
        Node::Fill,
        icon(
            t!("gl.refresh").to_string(),
            "refresh",
            "refresh-cw",
            state.link != Link::Elsewhere && !state.busy,
        ),
    ])
    .spacing(6.0)
}

// ─── The connection ─────────────────────────────────────────────────────────

/// The project is on another forge: nothing is asked for.
fn elsewhere(host: &str) -> Node {
    column([
        text(t!("gl.elsewhere_title").to_string())
            .style(TextStyle::Heading)
            .icon("info"),
        muted(t!("gl.elsewhere_help", host = host).to_string()),
    ])
    .spacing(8.0)
    .padding(8.0)
}

/// The server did not answer: the token is not in question.
fn unreachable(host: &str, error: &str) -> Node {
    column([
        text(t!("gl.unreachable_title", host = host).to_string())
            .style(TextStyle::Heading)
            .icon("triangle-alert"),
        notice(error, Tone::Warn),
        muted(t!("gl.unreachable_help").to_string()),
        row([
            labelled(
                t!("gl.try_again").to_string(),
                "refresh",
                "rotate-ccw",
                true,
            )
            .button_style(ButtonStyle::Primary),
            labelled(
                t!("gl.plugin_settings").to_string(),
                "settings:open",
                "settings",
                true,
            ),
        ])
        .spacing(6.0),
    ])
    .spacing(8.0)
    .padding(8.0)
}

/// The token of the server is asked for.
fn connect(state: &State, host: &str, error: Option<&String>) -> Node {
    let mut parts = vec![text(t!("gl.connect_title", host = host).to_string())
        .style(TextStyle::Heading)
        .icon("key-round")];
    if let Some(error) = error {
        parts.push(notice(error.clone(), Tone::Warn));
    }
    parts.extend([
        muted(t!("gl.connect_help", host = host).to_string()),
        caption(t!("gl.token").to_string()),
        input("token", state.token.clone(), "glpat-…")
            .secret()
            .on_submit("connect"),
        caption(t!("gl.address_title").to_string()),
        input("address", state.address.clone(), format!("https://{host}")).on_submit("connect"),
        row([
            Node::Fill,
            labelled(
                t!("gl.connect").to_string(),
                "connect",
                "log-in",
                !state.busy,
            )
            .button_style(ButtonStyle::Primary),
        ]),
    ]);
    scroll(row([column(parts).spacing(8.0).padding(8.0).width(620.0)]))
}

// ─── Merge requests ─────────────────────────────────────────────────────────

/// The rest of the list of the tab, when there is some.
fn and_more(state: &State, list: Node) -> Node {
    if !state.more[state.tab as usize] {
        return scroll(list);
    }
    let more = labelled(
        t!("gl.show_more").to_string(),
        "more",
        "chevron-down",
        !state.busy,
    )
    .button_style(ButtonStyle::Ghost);
    scroll(column([list, row([Node::Fill, more, Node::Fill])]).spacing(6.0))
}

fn requests_view(state: &State) -> Node {
    let pick = |id: &str, all: &[&str], at: usize| {
        let labels: Vec<String> = all.iter().map(|f| filter_label(f)).collect();
        select(id, labels, Some(filter_label(all[at]))).width(140.0)
    };
    let mut left = vec![
        row([
            input(
                "search",
                state.search_typed.clone(),
                t!("gl.search").to_string(),
            )
            .icon("search")
            .on_submit("search:go"),
            labelled(
                t!("gl.new_short").to_string(),
                "mr:new",
                "plus",
                !state.busy,
            )
            .button_style(ButtonStyle::Accent)
            .tooltip(t!("gl.mr_new").to_string())
            .active(state.new_open),
        ])
        .spacing(6.0),
        row([
            pick("filter", &FILTERS, state.filter),
            pick("scope", &SCOPES, state.scope),
        ])
        .spacing(6.0),
    ];
    match &state.requests {
        None => left.push(muted(t!("gl.loading").to_string())),
        Some(found) if found.is_empty() => left.push(muted(t!("gl.mr_none").to_string())),
        Some(found) => {
            let mut all = list("mrs", found.iter().map(request_item));
            if let Some(shown) = state.shown.as_ref().filter(|_| !state.new_open) {
                all = all.selected(shown.request.iid.to_string());
            }
            left.push(and_more(state, all));
        }
    }
    let right = match (&state.new, &state.shown) {
        (Some(new), _) if state.new_open => new_request(state, new),
        (_, Some(shown)) => one_request(state, shown),
        _ => column([muted(t!("gl.pick_a_mr").to_string())]).padding(8.0),
    };
    split(column(left).spacing(6.0), right, LIST_SHARE).resizable("mrs")
}

/// A merge request of the list: its title, then its number, what stands out,
/// who, from where to where and when.
fn request_item(m: &MergeRequest) -> Item {
    let open = m.state == "opened";
    let (picto, stands_out) = match m.state.as_str() {
        "merged" => ("git-merge", None),
        "closed" => ("x", None),
        _ if m.has_conflicts => ("triangle-alert", Some(t!("gl.conflicts"))),
        _ if m.draft => ("pencil", Some(t!("gl.mr_draft"))),
        _ => ("git-pull-request", None),
    };
    let mut note = format!("!{} · ", m.iid);
    if let Some(said) = stands_out {
        note.push_str(&format!("{said} · "));
    }
    note.push_str(&summary(m));
    let it = item(m.iid.to_string(), m.title.clone())
        .icon(picto)
        .note(note)
        .menu([
            MenuItem::new(t!("gl.browse").to_string(), "mr:browse").icon("external-link"),
            MenuItem::new(t!("gl.copy_link").to_string(), "mr:link").icon("link"),
        ]);
    if open {
        it
    } else {
        it.dimmed()
    }
}

fn summary(m: &MergeRequest) -> String {
    format!(
        "{} · {} → {} · {}",
        m.author.username,
        m.source_branch,
        m.target_branch,
        relative_date(&m.updated_at)
    )
}

/// A list to pick a name in, under its title.
fn choice(id: &str, names: Vec<String>, value: &str, label: String) -> Node {
    column([
        caption(label),
        select(id, names, Some(value.to_string()).filter(|v| !v.is_empty())).width(280.0),
    ])
    .spacing(4.0)
    .width(280.0)
}

/// Those picked, each with a cross, and a list to add one. `form`: `new` or
/// `edit`, what is picked goes to; `kind`: `reviewer` or `label`.
fn several(form: &str, kind: &str, title: String, picked: &[String], all: Vec<String>) -> Node {
    let rest: Vec<String> = all.into_iter().filter(|n| !picked.contains(n)).collect();
    let mut parts = vec![
        caption(title),
        select(format!("{form}_{kind}"), rest, None)
            .placeholder(t!("gl.add_one").to_string())
            .width(280.0),
    ];
    parts.extend(picked.chunks(3).map(|names| {
        row(names.iter().map(|name| {
            labelled(short(name), format!("{form}_un{kind}:{name}"), "x", true)
                .tooltip(t!("gl.take_off", name = name.as_str()).to_string())
        }))
        .spacing(4.0)
    }));
    column(parts).spacing(4.0).width(280.0)
}

fn names_of(people: &[User]) -> Vec<String> {
    people.iter().map(|u| u.username.clone()).collect()
}

/// Who reads it and its labels, in the form that makes it or changes it.
fn around(state: &State, form: &str, reviewers: &[User], labels: &[String]) -> Node {
    let people = names_of(state.people.as_deref().unwrap_or_default());
    row([
        several(
            form,
            "reviewer",
            t!("gl.reviewers").to_string(),
            &names_of(reviewers),
            people,
        ),
        several(
            form,
            "label",
            t!("gl.labels").to_string(),
            labels,
            state.labels.clone(),
        ),
    ])
    .spacing(12.0)
}

fn new_request(state: &State, new: &NewMergeRequest) -> Node {
    let names = |all: &[crate::api::Branch]| all.iter().map(|b| b.name.clone()).collect();
    let here: Vec<String> = names(&state.branches);
    let source = match &state.fork_branches {
        _ if new.from.is_empty() => here.clone(),
        Some((of, found)) if *of == new.from => names(found),
        _ => Vec::new(),
    };
    let ready = !state.busy
        && !new.source.is_empty()
        && !new.target.is_empty()
        && !new.title.trim().is_empty()
        && (new.source != new.target || !new.from.is_empty());
    let mut parts = vec![text(t!("gl.mr_new").to_string())
        .style(TextStyle::Heading)
        .icon("git-pull-request")];
    let sources = state.sources();
    if sources.len() > 1 {
        let from = if new.from.is_empty() {
            &sources[0]
        } else {
            &new.from
        };
        parts.push(choice(
            "new_from",
            sources.clone(),
            from,
            t!("gl.mr_from").to_string(),
        ));
    }
    let mut ticks = vec![
        checkbox("new_draft", t!("gl.mr_draft").to_string(), new.draft),
        checkbox(
            "new_remove",
            t!("gl.mr_remove_source").to_string(),
            new.remove_source,
        ),
    ];
    // Nothing to choose when the project has a rule.
    if !matches!(state.squash_rule.as_str(), "always" | "never") {
        ticks.push(checkbox(
            "new_squash",
            t!("gl.mr_squash").to_string(),
            new.squash,
        ));
    }
    parts.extend([
        row([
            choice(
                "new_source",
                source,
                &new.source,
                t!("gl.mr_source").to_string(),
            ),
            choice(
                "new_target",
                here,
                &new.target,
                t!("gl.mr_target").to_string(),
            ),
        ])
        .spacing(12.0),
        muted(t!("gl.mr_pushed_hint").to_string()),
        caption(t!("gl.title").to_string()),
        input("new_title", new.title.clone(), ""),
        caption(t!("gl.description").to_string()),
        editor("new_description", new.description.clone(), "md").height(110.0),
        around(state, "new", &new.reviewers, &new.labels),
        row(ticks).spacing(12.0),
        row([
            Node::Fill,
            button(t!("gl.cancel").to_string(), "mr:cancel").enabled(!state.busy),
            labelled(t!("gl.create").to_string(), "mr:create", "check", ready)
                .button_style(ButtonStyle::Primary),
        ])
        .spacing(6.0),
    ]);
    scroll(column(parts).spacing(8.0).padding(8.0))
}

/// What can be changed in a merge request.
fn edit_request(state: &State, edit: &Edited) -> Node {
    let branches = state.branches.iter().map(|b| b.name.clone()).collect();
    let ready = !state.busy && !edit.title.trim().is_empty();
    scroll(
        column([
            caption(t!("gl.title").to_string()),
            input("edit_title", edit.title.clone(), ""),
            choice(
                "edit_target",
                branches,
                &edit.target,
                t!("gl.mr_target").to_string(),
            ),
            caption(t!("gl.description").to_string()),
            editor("edit_description", edit.description.clone(), "md").height(160.0),
            around(state, "edit", &edit.reviewers, &edit.labels),
            row([
                Node::Fill,
                button(t!("gl.cancel").to_string(), "edit:cancel").enabled(!state.busy),
                labelled(t!("gl.save").to_string(), "edit:save", "check", ready)
                    .button_style(ButtonStyle::Primary),
            ])
            .spacing(6.0),
        ])
        .spacing(8.0),
    )
}

/// A choice about how a merge is made.
pub struct MergeOption {
    pub action: &'static str,
    pub label: String,
    pub on: bool,
    /// The project has a rule: it can't be changed.
    pub fixed: bool,
}

pub fn merge_options(state: &State, shown: &Shown) -> Vec<MergeOption> {
    let how = shown.how();
    let option = |action, label: String, on| MergeOption {
        action,
        label,
        on,
        fixed: false,
    };
    let mut all = vec![
        MergeOption {
            fixed: matches!(state.squash_rule.as_str(), "always" | "never"),
            ..option("merge_squash", t!("gl.mr_squash").to_string(), how.squash)
        },
        option(
            "merge_remove",
            t!("gl.mr_remove_source").to_string(),
            how.remove_source,
        ),
    ];
    if shown.request.waits() {
        all.push(option(
            "merge_later",
            t!("gl.merge_later").to_string(),
            how.when_pipeline_succeeds,
        ));
    }
    all
}

fn one_request(state: &State, shown: &Shown) -> Node {
    let m = &shown.request;
    let free = !state.busy;
    let open = m.state == "opened";

    let mut head = vec![
        text(m.title.clone())
            .style(TextStyle::Heading)
            .icon("git-pull-request"),
        state_badge(m),
    ];
    if open && m.has_conflicts {
        head.push(badge(t!("gl.conflicts").to_string(), Tone::Warn));
    }
    // What stands in its way, and who approved.
    let mut pills = Vec::new();
    let approvals = shown.approvals.clone().unwrap_or_default();
    let missing = approvals.approvals_left.filter(|n| *n > 0);
    let why = m.detailed_merge_status.as_deref().filter(|_| open);
    if let Some(n) = missing.filter(|_| open) {
        let said = t!("gl.approvals_left", n = n).to_string();
        pills.push(badge(said, Tone::Quiet));
    }
    // Said with their number already.
    let counted = missing.is_some() && why == Some("not_approved");
    if let Some(why) = why.filter(|_| !counted).and_then(blocked) {
        pills.push(badge(why, Tone::Quiet));
    }
    if open && m.rebase_in_progress {
        pills.push(badge(t!("gl.rebasing").to_string(), Tone::Info));
    } else if let Some(n) = m.diverged_commits_count.filter(|n| open && *n > 0) {
        pills.push(badge(t!("gl.behind", n = n).to_string(), Tone::Quiet));
    }
    if open && m.merge_when_pipeline_succeeds {
        pills.push(badge(t!("gl.auto_merge").to_string(), Tone::Info));
    }
    if !approvals.approved_by.is_empty() {
        let who: Vec<&str> = approvals
            .approved_by
            .iter()
            .map(|a| a.user.username.as_str())
            .collect();
        let said = t!("gl.approved_by", who = who.join(", ")).to_string();
        pills.push(badge(said, Tone::Good));
    }

    let parts = [
        (
            Part::Files,
            "part:files",
            "file-diff",
            t!("gl.part_files").to_string(),
            shown.files.as_ref().map_or(0, Vec::len),
        ),
        (
            Part::Discussion,
            "part:discussion",
            "message-square",
            t!("gl.part_discussion").to_string(),
            shown
                .discussions
                .as_ref()
                .map_or(0, |all| all.iter().filter(|d| d.said()).count()),
        ),
        (
            Part::Overview,
            "part:overview",
            "info",
            t!("gl.part_overview").to_string(),
            0,
        ),
    ];
    let mut line = vec![
        group(parts.map(|(part, action, picto, label, count)| {
            let mut b = button(label, action)
                .icon(picto)
                .with_label()
                .button_style(ButtonStyle::Ghost)
                .active(shown.part == part);
            if count > 0 {
                b = b.count(count.to_string(), Tone::Quiet);
            }
            b
        })),
        Node::Fill,
    ];
    // What is rarely done: in the menu at the end.
    let item = |label: String, action: &str, picto: &str| {
        MenuItem::new(label, action).icon(picto).enabled(free)
    };
    let mut more = vec![
        MenuItem::new(t!("gl.browse").to_string(), "mr:browse").icon("external-link"),
        MenuItem::new(t!("gl.copy_link").to_string(), "mr:link").icon("link"),
        MenuItem::separator(),
        item(t!("gl.take").to_string(), "mr:take", "git-branch"),
        item(t!("gl.edit").to_string(), "mr:edit", "pencil"),
    ];
    if open {
        if approvals.user_has_approved {
            line.push(
                labelled(
                    t!("gl.approved_mine").to_string(),
                    "mr:unapprove",
                    "user-check",
                    free,
                )
                .active(true)
                .tooltip(t!("gl.unapprove").to_string()),
            );
        } else if approvals.user_can_approve != Some(false) {
            line.push(
                labelled(t!("gl.approve").to_string(), "mr:approve", "check", free)
                    .button_style(ButtonStyle::Accent),
            );
        }
        let still = free && !m.rebase_in_progress;
        if m.detailed_merge_status.as_deref() == Some("need_rebase") {
            line.push(labelled(
                t!("gl.rebase").to_string(),
                "confirm:mr:rebase",
                "refresh-cw",
                still,
            ));
        } else if m.diverged_commits_count.is_some_and(|n| n > 0) {
            more.push(item(
                t!("gl.rebase").to_string(),
                "confirm:mr:rebase",
                "refresh-cw",
            ));
        }
        if m.draft {
            line.push(
                labelled(t!("gl.mark_ready").to_string(), "mr:ready", "check", free)
                    .button_style(ButtonStyle::Primary),
            );
        } else {
            more.push(item(t!("gl.mark_draft").to_string(), "mr:draft", "square"));
            if m.merge_when_pipeline_succeeds {
                line.push(labelled(
                    t!("gl.auto_merge_cancel").to_string(),
                    "mr:auto_cancel",
                    "x",
                    free,
                ));
            } else if m.sha.is_some() && !m.has_conflicts {
                // How it is merged: ticked in the menu, said again when asked.
                line.push(
                    labelled(
                        t!("gl.merge").to_string(),
                        "confirm:mr:merge",
                        "git-merge",
                        still,
                    )
                    .button_style(ButtonStyle::Primary)
                    .dropdown(merge_options(state, shown).into_iter().map(|o| {
                        MenuItem::new(o.label, o.action)
                            .icon(if o.on { "check" } else { "square" })
                            .enabled(!o.fixed)
                    })),
                );
            }
        }
        more.push(MenuItem::separator());
        more.push(item(t!("gl.mr_close").to_string(), "confirm:mr:close", "x"));
    } else if m.state == "closed" {
        line.push(labelled(
            t!("gl.mr_reopen").to_string(),
            "mr:reopen",
            "rotate-ccw",
            free,
        ));
    }
    more.push(
        item(
            t!("gl.mr_delete").to_string(),
            "confirm:mr:delete",
            "trash-2",
        )
        .danger(),
    );
    line.push(
        button(t!("gl.more").to_string(), "")
            .icon("ellipsis")
            .button_style(ButtonStyle::Ghost)
            .dropdown(more),
    );
    let mut all = vec![
        row(head).spacing(10.0),
        muted(format!("!{} · {}", m.iid, summary(m))),
    ];
    if !pills.is_empty() {
        all.push(row(pills).spacing(6.0));
    }
    // What the last merge or rebase, done by GitLab by itself, met.
    if let Some(why) = m.merge_error.as_ref().filter(|w| open && !w.is_empty()) {
        all.push(notice(why.clone(), Tone::Warn));
    }
    all.push(row(line).spacing(6.0));
    all.push(match (shown.part, &shown.edit) {
        (Part::Files, _) => files_part(state, shown),
        (Part::Discussion, _) => discussion_part(state, shown),
        (Part::Overview, Some(edit)) => edit_request(state, edit),
        (Part::Overview, None) => overview_part(state, shown),
    });
    column(all).spacing(6.0).padding(8.0)
}

/// The letter of a change and its tone, as the Git panel has them.
fn change_of(f: &FileDiff) -> (&'static str, Tone) {
    if f.new_file {
        ("A", Tone::Good)
    } else if f.deleted_file {
        ("D", Tone::Warn)
    } else if f.renamed_file {
        ("R", Tone::Accent)
    } else {
        ("M", Tone::Accent)
    }
}

/// The files under their folders, as the Git panel shows changes. They are
/// sorted that way (see `actions`): the arrows of the diff follow the tree.
fn files_tree(shown: &Shown, files: &[FileDiff]) -> Node {
    let mut top: Vec<TreeItem> = Vec::new();
    for (at, f) in files.iter().enumerate() {
        let (letter, tone) = change_of(f);
        let file = tree_item(format!("f:{at}"), f.name())
            .icon("file")
            .status(letter, tone)
            .selected(at == shown.file);
        let dir = f.dir();
        if dir.is_empty() {
            top.push(file);
            continue;
        }
        let id = format!("d:{dir}");
        if top.last().is_none_or(|last| last.id != id) {
            let (parent, name) = dir.rsplit_once('/').unwrap_or(("", dir));
            let mut folder = tree_item(id, name)
                .icon("folder")
                .expandable()
                .expanded(!shown.folded.contains(dir));
            if !parent.is_empty() {
                folder = folder.detail(format!("{parent}/"));
            }
            top.push(folder);
        }
        if let Some(folder) = top.last_mut() {
            folder.children.push(file);
        }
    }
    tree("mr_files", top)
}

/// The first words of a thread, beside its line.
fn note_of(shown: &Shown, d: &Discussion) -> Option<DiffNote> {
    let (file, at) = shown.place(d).filter(|_| d.said())?;
    let first = d.notes.iter().find(|n| !n.system)?;
    let answers = d.notes.iter().filter(|n| !n.system).count() - 1;
    let mut said = format!(
        "{} : {}",
        first.author.username,
        first.body.lines().next().unwrap_or_default()
    );
    if answers > 0 {
        said.push_str(&format!(" (+{answers})"));
    }
    (file == shown.file).then_some(DiffNote {
        line: at.line,
        old: at.old,
        text: said,
        tone: if d.resolved() {
            Tone::Good
        } else {
            Tone::Accent
        },
    })
}

/// What is said of a line of the diff, and what to say of it.
fn spot_part(state: &State, shown: &Shown, spot: &Spot, at: DiffLine) -> Node {
    let said: Vec<Node> = shown
        .discussions
        .iter()
        .flatten()
        .filter(|d| d.said() && shown.place(d) == Some((shown.file, at)))
        .map(|d| thread(state, shown, d))
        .collect();
    let line = if at.old {
        t!("gl.spot_old", n = at.line)
    } else {
        t!("gl.spot_new", n = at.line)
    };
    let mut parts = vec![row([
        caption(line.to_string()),
        Node::Fill,
        labelled(
            t!("gl.spot_send").to_string(),
            "spot:send",
            "message-square-plus",
            !state.busy,
        )
        .button_style(ButtonStyle::Primary),
        icon(t!("gl.dismiss").to_string(), "spot:close", "x", true),
    ])
    .spacing(6.0)];
    if !said.is_empty() {
        parts.push(scroll(column(said).spacing(8.0)));
    }
    parts.push(editor("spot", spot.text.clone(), "md").height(64.0));
    column(parts).spacing(6.0)
}

/// The files, and the diff of the one picked.
fn files_part(state: &State, shown: &Shown) -> Node {
    let Some(files) = &shown.files else {
        return muted(t!("gl.loading").to_string());
    };
    let Some(file) = shown.picked() else {
        return muted(t!("gl.files_none").to_string());
    };
    let mut view = diff("mr-diff", shown.patch.clone())
        .diff_mode(DiffMode::Plain, None)
        .diff_files(shown.file, files.len(), "pdiff:nav");
    // Read otherwise only when both versions can be asked for.
    if shown.request.refs().is_some() {
        let threads = shown.discussions.iter().flatten();
        view = view
            .diff_options(
                shown.options.ignore_blanks,
                shown.options.context,
                "pdiff:opts",
            )
            .diff_notes(threads.filter_map(|d| note_of(shown, d)), "pdiff:comment");
    }
    // Its right side is the file now: the editor shows its problems there.
    if let Some(local) = shown.local.as_ref().filter(|_| !file.deleted_file) {
        view = view.diff_file(local.clone());
    }
    let at = shown.looked_at();
    view = view.diff_line(at);
    if let (Some(spot), Some(at)) = (&shown.spot, at) {
        view = split_vertical(view, spot_part(state, shown, spot, at), 0.5).resizable("mr-spot");
    }
    split(
        column([
            caption(t!("gl.files", n = files.len()).to_string()),
            scroll(files_tree(shown, files)),
        ])
        .spacing(6.0),
        view,
        0.3,
    )
    .resizable("mr-files")
}

fn discussion_part(state: &State, shown: &Shown) -> Node {
    let threads = match &shown.discussions {
        _ if shown.talk_error.is_some() => {
            notice(shown.talk_error.clone().unwrap_or_default(), Tone::Warn)
        }
        None => muted(t!("gl.loading").to_string()),
        Some(all) => {
            let said: Vec<Node> = all
                .iter()
                .filter(|d| d.said())
                .map(|d| thread(state, shown, d))
                .collect();
            if said.is_empty() {
                muted(t!("gl.comments_none").to_string())
            } else {
                column(said).spacing(8.0)
            }
        }
    };
    column([
        scroll(threads),
        separator(),
        row([
            caption(t!("gl.comment_new").to_string()),
            Node::Fill,
            labelled(
                t!("gl.comment_send").to_string(),
                "comment:send",
                "upload",
                !state.busy,
            )
            .button_style(ButtonStyle::Primary),
        ])
        .spacing(6.0),
        editor("comment", shown.comment.clone(), "md").height(64.0),
    ])
    .spacing(6.0)
}

fn thread(state: &State, shown: &Shown, d: &Discussion) -> Node {
    let mut parts = Vec::new();
    for (at, note) in d.notes.iter().filter(|n| !n.system).enumerate() {
        let mut who = vec![
            text(note.author.username.clone()).style(TextStyle::Bold),
            muted(relative_date(&note.created_at)),
        ];
        if at == 0 {
            // The line of the diff it is about.
            if let Some(position) = &note.position {
                if let Some(path) = position.new_path.as_ref().or(position.old_path.as_ref()) {
                    let line = position.new_line.or(position.old_line);
                    who.push(
                        text(format!(
                            "{path}{}",
                            line.map_or_else(String::new, |l| format!(":{l}"))
                        ))
                        .style(TextStyle::Mono),
                    );
                }
                // Of a diff that changed since: its line is another one.
                if !position.is_of(&shown.request) {
                    who.push(badge(t!("gl.outdated").to_string(), Tone::Quiet));
                }
            }
            if d.resolved() {
                who.push(badge(t!("gl.resolved").to_string(), Tone::Good));
            }
        } else {
            parts.push(separator());
        }
        parts.push(row(who).spacing(8.0));
        parts.push(markdown(note.body.clone()));
    }
    let answering = shown.reply.as_ref().filter(|(id, _)| *id == d.id);
    if let Some((_, answer)) = answering {
        parts.push(
            row([
                input("reply", answer.clone(), t!("gl.reply").to_string())
                    .focused()
                    .on_submit("reply:send"),
                button(t!("gl.send").to_string(), "reply:send")
                    .button_style(ButtonStyle::Accent)
                    .enabled(!state.busy),
            ])
            .spacing(6.0),
        );
    }
    let mut tools = vec![labelled(
        t!("gl.reply").to_string(),
        format!("reply:open:{}", d.id),
        "undo-2",
        answering.is_none(),
    )];
    if d.resolvable() {
        let (label, verb, picto) = if d.resolved() {
            (t!("gl.unresolve"), "unresolve", "rotate-ccw")
        } else {
            (t!("gl.resolve"), "resolve", "check")
        };
        tools.push(labelled(
            label.to_string(),
            format!("{verb}:{}", d.id),
            picto,
            !state.busy,
        ));
    }
    if shown.part == Part::Discussion && shown.place(d).is_some() {
        tools.push(labelled(
            t!("gl.see_in_diff").to_string(),
            format!("spot:thread:{}", d.id),
            "file-diff",
            true,
        ));
    }
    parts.push(row(tools).spacing(6.0));
    card(parts).spacing(8.0)
}

/// What the merge request says of itself, and its pipelines.
fn overview_part(state: &State, shown: &Shown) -> Node {
    let said = shown.request.description.as_deref().unwrap_or_default();
    let mut runs = vec![caption(t!("gl.pipeline").to_string())];
    if shown.pipelines.is_empty() {
        runs.push(muted(t!("gl.pipeline_none").to_string()));
    }
    runs.extend(shown.pipelines.iter().take(MAX_PIPELINES).map(|p| {
        row([
            status_badge(&p.status),
            text(format!("#{}", p.id)).style(TextStyle::Bold),
            muted(relative_date(&p.created_at)),
            Node::Fill,
            labelled(
                t!("gl.jobs").to_string(),
                format!("pipeline:show:{}", p.id),
                "list-tree",
                true,
            ),
        ])
        .spacing(8.0)
    }));
    let m = &shown.request;
    let one = |label: String, names: Vec<String>| {
        let mut parts = vec![muted(label)];
        if names.is_empty() {
            parts.push(muted("—"));
        }
        parts.extend(names.into_iter().map(|n| badge(n, Tone::Quiet)));
        row(parts).spacing(6.0)
    };
    scroll(
        column([
            card([
                one(t!("gl.reviewers").to_string(), names_of(&m.reviewers)),
                one(t!("gl.labels").to_string(), m.labels.clone()),
            ])
            .spacing(6.0),
            card(runs),
            card([
                row([
                    caption(t!("gl.description_title").to_string()),
                    Node::Fill,
                    labelled(t!("gl.edit").to_string(), "mr:edit", "pencil", !state.busy),
                ]),
                if said.trim().is_empty() {
                    muted(t!("gl.description_none").to_string())
                } else {
                    markdown(said)
                },
            ]),
        ])
        .spacing(8.0),
    )
}

// ─── Pipelines ──────────────────────────────────────────────────────────────

fn pipelines_view(state: &State) -> Node {
    let mut left = vec![row([
        caption(t!("gl.tab_pipelines").to_string()),
        Node::Fill,
        labelled(
            t!("gl.run_short").to_string(),
            "run:new",
            "play",
            !state.busy,
        )
        .button_style(ButtonStyle::Accent)
        .tooltip(t!("gl.run_title").to_string())
        .active(state.run_form),
    ])
    .spacing(6.0)];
    match &state.pipelines {
        None => left.push(muted(t!("gl.loading").to_string())),
        Some(found) if found.is_empty() => left.push(muted(t!("gl.pipeline_none").to_string())),
        Some(found) => {
            let mut all = list(
                "pipelines",
                found.iter().map(|p| {
                    let (said, tone) = status_of(&p.status);
                    item(p.id.to_string(), short(&p.reference))
                        .icon("play")
                        .note(format!(
                            "#{} · {} · {}",
                            p.id,
                            p.sha.get(..8).unwrap_or(&p.sha),
                            relative_date(&p.created_at)
                        ))
                        .badge(said, tone)
                }),
            );
            if let Some(run) = state.pipeline.as_ref().filter(|_| !state.run_form) {
                all = all.selected(run.id.to_string());
            }
            left.push(and_more(state, all));
        }
    }
    let right = match &state.pipeline {
        _ if state.run_form => new_run(state),
        None => column([muted(t!("gl.pick_a_pipeline").to_string())]).padding(8.0),
        Some(run) => one_pipeline(state, run),
    };
    split(column(left).spacing(6.0), right, LIST_SHARE).resizable("pipelines")
}

/// What a pipeline is started with.
fn new_run(state: &State) -> Node {
    let titled = |title: String, about: String| {
        row([caption(title.clone()), help(title, about)]).spacing(8.0)
    };
    scroll(row([column([
        text(t!("gl.run_title").to_string())
            .style(TextStyle::Heading)
            .icon("play"),
        caption(t!("gl.ref").to_string()),
        input(
            "run_ref",
            state.run_ref.clone(),
            state.default_branch.clone(),
        )
        .icon("git-branch")
        .on_submit("pipeline:run"),
        titled(
            t!("gl.run_variables").to_string(),
            t!("gl.run_variables_help").to_string(),
        ),
        editor("run_variables", state.run_variables.clone(), "sh").height(90.0),
        titled(
            t!("gl.run_inputs").to_string(),
            t!("gl.run_inputs_help").to_string(),
        ),
        editor("run_inputs", state.run_inputs.clone(), "sh").height(60.0),
        row([
            Node::Fill,
            button(t!("gl.cancel").to_string(), "run:cancel").enabled(!state.busy),
            labelled(
                t!("gl.run_short").to_string(),
                "pipeline:run",
                "play",
                !state.busy,
            )
            .button_style(ButtonStyle::Primary),
        ])
        .spacing(6.0),
    ])
    .spacing(8.0)
    .padding(8.0)
    .width(520.0)]))
}

fn one_pipeline(state: &State, run: &Run) -> Node {
    let free = !state.busy;
    let id = run.id;
    let listed = state.pipelines.iter().flatten().find(|p| p.id == id);
    let known = run.about.as_ref().or(listed);
    let mut head = Vec::new();
    if let Some(parent) = run.from.last() {
        head.push(icon(
            t!("gl.back_to", id = parent).to_string(),
            "pipeline:back",
            "undo-2",
            true,
        ));
    }
    head.push(
        text(format!("#{id}"))
            .style(TextStyle::Heading)
            .icon("play"),
    );
    if let Some(p) = known {
        head.push(status_badge(&p.status));
        head.push(muted(format!(
            "{} · {}",
            p.reference,
            relative_date(&p.created_at)
        )));
    }
    let mut more = Vec::new();
    if let Some(p) = known.filter(|p| !p.web_url.is_empty()) {
        more.push(
            MenuItem::new(t!("gl.browse").to_string(), format!("open:{}", p.web_url))
                .icon("external-link"),
        );
    }
    more.push(
        MenuItem::new(
            t!("gl.delete").to_string(),
            format!("confirm:pipeline:delete:{id}"),
        )
        .icon("trash-2")
        .danger()
        .enabled(free),
    );
    head.extend([
        Node::Fill,
        labelled(
            t!("gl.retry").to_string(),
            format!("pipeline:retry:{id}"),
            "rotate-ccw",
            free,
        ),
        labelled(
            t!("gl.stop").to_string(),
            format!("pipeline:cancel:{id}"),
            "square",
            free && known.is_none_or(Pipeline::running),
        ),
        button(t!("gl.more").to_string(), "")
            .icon("ellipsis")
            .button_style(ButtonStyle::Ghost)
            .dropdown(more),
    ]);
    let body = match &run.jobs {
        None => muted(t!("gl.loading").to_string()),
        Some(jobs) => {
            // GitLab gives the latest first: the stages in the order they run.
            let mut lines: Vec<(u64, &str, Node)> = jobs
                .iter()
                .map(|j| (j.id, j.stage.as_str(), job(state, j)))
                .chain(
                    run.bridges
                        .iter()
                        .map(|b| (b.id, b.stage.as_str(), bridge(state, b))),
                )
                .collect();
            lines.sort_by_key(|(id, ..)| *id);
            let mut stages: Vec<(&str, Vec<Node>)> = Vec::new();
            for (_, stage, line) in lines {
                match stages.iter_mut().find(|(known, _)| *known == stage) {
                    Some((_, lines)) => lines.push(line),
                    None => stages.push((stage, vec![line])),
                }
            }
            column(stages.into_iter().map(|(stage, mut lines)| {
                lines.insert(0, caption(stage));
                card(lines).spacing(6.0)
            }))
            .spacing(8.0)
        }
    };
    column([row(head).spacing(6.0), scroll(body)])
        .spacing(8.0)
        .padding(8.0)
}

/// A job that started another pipeline: shown here when it is of this
/// project, else on its page.
fn bridge(state: &State, b: &Bridge) -> Node {
    let child = b.downstream_pipeline.as_ref();
    let status = child.map_or(&b.status, |c| &c.status);
    let mut line = vec![status_badge(status), text(b.name.clone())];
    if let Some(child) = child {
        line.push(muted(t!("gl.child", id = child.id).to_string()));
        line.push(Node::Fill);
        line.push(if child.project_id == state.project_id {
            labelled(
                t!("gl.jobs").to_string(),
                format!("pipeline:child:{}", child.id),
                "list-tree",
                true,
            )
        } else {
            icon(
                t!("gl.browse").to_string(),
                format!("open:{}", child.web_url),
                "external-link",
                true,
            )
        });
    }
    row(line).spacing(8.0)
}

fn job(state: &State, j: &Job) -> Node {
    let mut line = vec![status_badge(&j.status), text(j.name.clone())];
    if let Some(seconds) = j.duration {
        line.push(muted(format!("{} s", seconds.round())));
    }
    line.push(Node::Fill);
    line.push(icon(
        t!("gl.log").to_string(),
        format!("job:log:{}", j.id),
        "file-text",
        true,
    ));
    if !j.web_url.is_empty() {
        line.push(icon(
            t!("gl.browse").to_string(),
            format!("open:{}", j.web_url),
            "external-link",
            true,
        ));
    }
    let free = !state.busy;
    match j.status.as_str() {
        // A job started by hand often deploys: it is confirmed.
        "manual" => line.push(icon(
            t!("gl.play").to_string(),
            format!("confirm:job:play:{}", j.id),
            "play",
            free,
        )),
        "running" | "pending" | "created" => line.push(icon(
            t!("gl.stop").to_string(),
            format!("job:cancel:{}", j.id),
            "square",
            free,
        )),
        "failed" | "canceled" | "success" => line.push(icon(
            t!("gl.retry").to_string(),
            format!("job:retry:{}", j.id),
            "rotate-ccw",
            free,
        )),
        _ => {}
    }
    row(line).spacing(8.0)
}

// ─── Tags ───────────────────────────────────────────────────────────────────

fn tags_view(state: &State) -> Node {
    let mut left = vec![row([
        caption(t!("gl.tab_tags").to_string()),
        badge(
            state.tags.as_ref().map_or(0, Vec::len).to_string(),
            Tone::Quiet,
        ),
        Node::Fill,
        labelled(
            t!("gl.new_short").to_string(),
            "tag:new",
            "plus",
            !state.busy,
        )
        .button_style(ButtonStyle::Accent)
        .tooltip(t!("gl.tag_create").to_string())
        .active(state.tag_form),
    ])
    .spacing(6.0)];
    match &state.tags {
        None => left.push(muted(t!("gl.loading").to_string())),
        Some(found) if found.is_empty() => left.push(muted(t!("gl.tags_none").to_string())),
        Some(found) => {
            let published = |name: &str| state.releases.iter().any(|r| r.tag_name == name);
            let tags = found.iter().map(|tag| {
                let it = item(tag.name.clone(), tag.name.clone())
                    .icon("tag")
                    .note(format!("{} {}", tag.commit.short_id, tag.commit.title));
                if published(&tag.name) {
                    it.badge(t!("gl.release").to_string(), Tone::Good)
                } else {
                    it
                }
            });
            // Published, their tags further than those read.
            let others = state
                .releases
                .iter()
                .filter(|r| !found.iter().any(|t| t.name == r.tag_name))
                .map(|r| {
                    item(r.tag_name.clone(), r.tag_name.clone())
                        .icon("tag")
                        .note(r.name.clone().unwrap_or_default())
                        .badge(t!("gl.release").to_string(), Tone::Good)
                });
            let mut all = list("tags", tags.chain(others));
            if let Some(name) = state.tag.as_ref().filter(|_| !state.tag_form) {
                all = all.selected(name.clone());
            }
            left.push(and_more(state, all));
        }
    }
    let right = match (&state.release_form, &state.tag) {
        _ if state.tag_form => new_tag(state),
        (Some(form), _) => edit_release(state, form),
        (_, Some(name)) => one_tag(state, name),
        _ => column([muted(t!("gl.pick_a_tag").to_string())]).padding(8.0),
    };
    split(column(left).spacing(6.0), right, LIST_SHARE).resizable("tags")
}

fn one_tag(state: &State, name: &str) -> Node {
    let free = !state.busy;
    let tag = state.tags.iter().flatten().find(|t| t.name == name);
    let release = state.releases.iter().find(|r| r.tag_name == name);
    let mut title = vec![text(name).style(TextStyle::Heading).icon("tag")];
    if tag.is_some_and(|t| t.protected) {
        title.push(badge(t!("gl.protected").to_string(), Tone::Quiet));
    }
    let mut parts = vec![row(title).spacing(10.0)];
    if let Some(tag) = tag {
        parts.push(
            row([
                text(tag.commit.short_id.clone()).style(TextStyle::Mono),
                muted(tag.commit.title.clone()),
            ])
            .spacing(8.0),
        );
    }
    let (label, picto) = if release.is_some() {
        (t!("gl.release_edit"), "pencil")
    } else {
        (t!("gl.release_new"), "package")
    };
    let mut tools = vec![
        labelled(label.to_string(), "release:new", picto, free),
        labelled(
            t!("gl.browse").to_string(),
            format!("tag:browse:{name}"),
            "external-link",
            true,
        ),
    ];
    let mut more = Vec::new();
    if release.is_some() {
        more.push(
            MenuItem::new(
                t!("gl.release_delete").to_string(),
                format!("confirm:release:delete:{name}"),
            )
            .icon("package")
            .danger()
            .enabled(free),
        );
    }
    more.push(
        MenuItem::new(
            t!("gl.tag_delete").to_string(),
            format!("confirm:tag:delete:{name}"),
        )
        .icon("trash-2")
        .danger()
        .enabled(free),
    );
    tools.push(
        button(t!("gl.more").to_string(), "")
            .icon("ellipsis")
            .button_style(ButtonStyle::Ghost)
            .dropdown(more),
    );
    parts.push(row(tools).spacing(6.0));
    let said = tag.and_then(|t| t.message.as_deref()).unwrap_or_default();
    if !said.trim().is_empty() {
        parts.push(card([text(said.trim())]));
    }
    if let Some(release) = release {
        parts.push(release_card(release));
    }
    scroll(column(parts).spacing(10.0).padding(8.0))
}

fn release_card(release: &Release) -> Node {
    let name = release.name.as_ref().unwrap_or(&release.tag_name);
    let mut head = vec![
        text(name.clone()).style(TextStyle::Bold).icon("package"),
        muted(relative_date(
            release.released_at.as_deref().unwrap_or_default(),
        )),
    ];
    if let Some(page) = &release.links.page {
        head.push(Node::Fill);
        head.push(icon(
            t!("gl.browse").to_string(),
            format!("open:{page}"),
            "external-link",
            true,
        ));
    }
    let mut parts = vec![row(head).spacing(8.0)];
    if let Some(notes) = release
        .description
        .as_ref()
        .filter(|n| !n.trim().is_empty())
    {
        parts.push(markdown(notes.clone()));
    }
    parts.extend(release.assets.links.iter().map(|a| {
        row([labelled(
            a.name.clone(),
            format!("open:{}", a.url),
            "download",
            true,
        )])
    }));
    card(parts).spacing(8.0)
}

fn edit_release(state: &State, form: &ReleaseForm) -> Node {
    let title = if form.known {
        t!("gl.release_edit")
    } else {
        t!("gl.release_new")
    };
    scroll(
        column([
            text(format!("{title} — {}", form.tag))
                .style(TextStyle::Heading)
                .icon("package"),
            caption(t!("gl.title").to_string()),
            input("release_name", form.name.clone(), ""),
            caption(t!("gl.release_notes").to_string()),
            editor("release_notes", form.notes.clone(), "md").height(200.0),
            row([
                Node::Fill,
                button(t!("gl.cancel").to_string(), "release:cancel").enabled(!state.busy),
                labelled(
                    t!("gl.save").to_string(),
                    "release:save",
                    "check",
                    !state.busy,
                )
                .button_style(ButtonStyle::Primary),
            ])
            .spacing(6.0),
        ])
        .spacing(8.0)
        .padding(8.0),
    )
}

fn new_tag(state: &State) -> Node {
    scroll(row([column([
        text(t!("gl.tag_create").to_string())
            .style(TextStyle::Heading)
            .icon("tag"),
        caption(t!("gl.tag_name").to_string()),
        input("tag_name", state.tag_name.clone(), "v1.0.0"),
        caption(t!("gl.ref").to_string()),
        input(
            "tag_ref",
            state.tag_ref.clone(),
            state.default_branch.clone(),
        ),
        caption(t!("gl.tag_message").to_string()),
        input("tag_message", state.tag_message.clone(), "").on_submit("tag:create"),
        row([
            Node::Fill,
            button(t!("gl.cancel").to_string(), "tag:cancel").enabled(!state.busy),
            labelled(
                t!("gl.create").to_string(),
                "tag:create",
                "check",
                !state.busy,
            )
            .button_style(ButtonStyle::Primary),
        ])
        .spacing(6.0),
    ])
    .spacing(8.0)
    .padding(8.0)
    .width(520.0)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Note, Tag, User};
    use crate::remote::{Checkout, Project};

    fn ready() -> State {
        State {
            checkout: Some(Checkout {
                root: "/repo".into(),
                project: Project {
                    host: "gitlab.com".into(),
                    path: "a/b".into(),
                    ..Project::default()
                },
                branch: Some("topic".into()),
                remotes: Vec::new(),
            }),
            link: Link::Ready(User::default()),
            ..State::default()
        }
    }

    fn drawn(state: &State) -> String {
        serde_json::to_string(&panel(state)).unwrap()
    }

    fn refs() -> Option<crate::api::SaidRefs> {
        Some(crate::api::SaidRefs {
            base_sha: Some("ba5e".into()),
            start_sha: None,
            head_sha: Some("abc".into()),
        })
    }

    fn request() -> MergeRequest {
        MergeRequest {
            iid: 4,
            title: "A change".into(),
            state: "opened".into(),
            sha: Some("abc".into()),
            ..MergeRequest::default()
        }
    }

    #[test]
    fn without_a_project_or_a_token_the_panel_says_what_to_do() {
        assert!(drawn(&State::default()).contains(&t!("gl.no_project").to_string()));
        let mut state = ready();
        state.link = Link::NoToken;
        let said = drawn(&state);
        assert!(said.contains("\"connect\"") && said.contains("gitlab.com"));
        assert!(said.contains("\"secret\":true"), "the token is hidden");
    }

    #[test]
    fn a_merge_request_offers_its_merge_only_when_it_can_be_merged() {
        let mut state = ready();
        state.shown = Some(Shown {
            request: request(),
            ..Shown::default()
        });
        assert!(drawn(&state).contains("confirm:mr:merge"));
        for change in [
            (|m: &mut MergeRequest| m.draft = true) as fn(&mut MergeRequest),
            |m| m.has_conflicts = true,
            |m| m.state = "merged".into(),
            |m| m.sha = None,
        ] {
            let mut other = state.shown.clone().unwrap();
            change(&mut other.request);
            let mut s = ready();
            s.shown = Some(other);
            assert!(!drawn(&s).contains("confirm:mr:merge"));
        }
        assert!(drawn(&state).contains("confirm:mr:delete"));
    }

    /// A merge request of two files, the second picked.
    fn with_files() -> State {
        let file = |path: &str| FileDiff {
            old_path: path.into(),
            new_path: path.into(),
            diff: "@@ -1,3 +1,3 @@\n fn main() {\n-    old();\n+    new(\"a\");\n }\n".into(),
            ..FileDiff::default()
        };
        let files = vec![file("README.md"), file("src/app/main.rs")];
        let mut state = ready();
        state.shown = Some(Shown {
            request: MergeRequest {
                diff_refs: refs(),
                ..request()
            },
            file: 1,
            patch: files[1].patch(),
            files: Some(files),
            ..Shown::default()
        });
        state
    }

    #[test]
    fn the_diff_of_the_file_picked_is_in_the_panel_with_its_tools() {
        let mut state = with_files();
        let said = drawn(&state);
        assert!(said.contains("\"type\":\"diff\"") && said.contains("+++ b/src/app/main.rs"));
        assert!(said.contains("\"files\":[1,2]") && said.contains("pdiff:nav"));
        assert!(said.contains("pdiff:opts"));
        assert!(!said.contains("\"file\":\"/repo"), "not the file now");
        // On the disk as in the merge request: its problems are shown.
        let shown = state.shown.as_mut().unwrap();
        shown.local = Some("/repo/src/app/main.rs".into());
        assert!(drawn(&state).contains("\"file\":\"/repo/src/app/main.rs\""));
        // Under its folder, its letter beside it.
        let said = drawn(&state);
        assert!(said.contains("\"id\":\"d:src/app\"") && said.contains("\"id\":\"f:1\""));
        // Without the commits it is between, it can't be read otherwise.
        state.shown.as_mut().unwrap().request.diff_refs = None;
        assert!(!drawn(&state).contains("pdiff:opts"));
        // The other parts have no diff.
        state.shown.as_mut().unwrap().part = Part::Overview;
        assert!(!drawn(&state).contains("\"type\":\"diff\""));
    }

    #[test]
    fn the_projects_open_are_in_the_menu_and_those_of_another_forge_are_greyed() {
        let mut state = ready();
        let mut here = state.checkout.clone().unwrap();
        here.root = "/code/app".into();
        state.checkout = Some(here.clone());
        state.projects = vec![("/code/app".into(), Some(here.clone()))];
        assert!(!drawn(&state).contains("project:open:"), "nothing to pick");
        let mut second = here.clone();
        second.root = "/code/second".into();
        let mut other = here;
        other.root = "/code/other".into();
        other.project.host = "github.com".into();
        state.projects.extend([
            ("/code/second".into(), Some(second)),
            ("/code/other".into(), Some(other)),
            ("/code/notes".into(), None),
        ]);
        let menu = project_menu(&state);
        let seen: Vec<_> = menu[..4]
            .iter()
            .map(|m| (m.action.as_str(), m.icon.as_deref().unwrap(), m.enabled))
            .collect();
        assert_eq!(
            seen,
            [
                ("project:open:/code/app", "check", true),
                ("project:open:/code/second", "folder", true),
                ("project:open:/code/other", "folder", false),
                ("project:open:/code/notes", "folder", false),
            ]
        );
        assert_eq!(menu[2].label, "other — github.com");
    }

    #[test]
    fn a_project_of_another_forge_is_told_and_no_token_is_asked_for() {
        let mut state = ready();
        state.checkout.as_mut().unwrap().project.host = "github.com".into();
        state.link = Link::Elsewhere;
        let said = drawn(&state);
        assert!(said.contains("github.com") && !said.contains("\"secret\":true"));
    }

    #[test]
    fn the_form_of_a_new_request_stays_while_another_one_is_read() {
        let mut state = with_files();
        state.new = Some(NewMergeRequest {
            title: "Typed".into(),
            ..NewMergeRequest::default()
        });
        assert!(!drawn(&state).contains("Typed"));
        state.new_open = true;
        assert!(drawn(&state).contains("Typed"));
    }

    /// Writes the panels of a few states, to draw them with the editor:
    /// `DUMP_UI=/tmp/ui cargo test dump_the_renders -- --ignored`, then in
    /// `ardoise`: `PLUGIN_UI=/tmp/ui PANEL_JSON=files.json SCENE=git_panel
    /// SNAPSHOT=/tmp/look.png cargo test look_tests -- --ignored`.
    #[test]
    #[ignore]
    fn dump_the_renders() {
        let dir = std::path::PathBuf::from(std::env::var("DUMP_UI").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        rust_i18n::set_locale(&std::env::var("LANGUAGE").unwrap_or("fr".into()));
        let write = |name: &str, state: &State| {
            std::fs::write(dir.join(format!("{name}.json")), drawn(state)).unwrap();
        };
        let mut state = ready();
        state.checkout.as_mut().unwrap().project.path = "acme/monorepo".into();
        state.link = Link::NoToken;
        write("connect", &state);
        state.link = Link::Failed(t!("gl.err_token").to_string());
        write("refused", &state);
        state.link = Link::Elsewhere;
        state.checkout.as_mut().unwrap().project.host = "github.com".into();
        write("elsewhere", &state);
        state.checkout.as_mut().unwrap().project.host = "gitlab.com".into();
        state.link = Link::Unreachable("GitLab n'a pas été joint : délai dépassé".into());
        write("unreachable", &state);

        let mut state = with_files();
        state.checkout.as_mut().unwrap().project.path = "acme/monorepo".into();
        let ada = User {
            id: 1,
            username: "ada".into(),
            name: "Ada".into(),
        };
        let bob = User {
            id: 2,
            username: "bob".into(),
            name: "Bob".into(),
        };
        let many = |iid: u64, title: &str, change: fn(&mut MergeRequest)| {
            let mut m = MergeRequest {
                iid,
                title: title.into(),
                author: ada.clone(),
                source_branch: "poc/sound2video".into(),
                target_branch: "staging".into(),
                updated_at: "2026-12-03T10:00:00Z".into(),
                diff_refs: refs(),
                ..request()
            };
            change(&mut m);
            m
        };
        let requests = vec![
            many(697, "POC audio 2 video", |m| {
                m.detailed_merge_status = Some("not_approved".into());
                m.diverged_commits_count = Some(3);
                m.labels = vec!["audio".into(), "poc".into()];
            }),
            many(690, "Sécuriser la page d'export", |m| {
                m.has_conflicts = true;
            }),
            many(688, "Mettre à jour les dépendances", |m| m.draft = true),
        ];
        let shown = state.shown.as_mut().unwrap();
        shown.request = requests[0].clone();
        let note = |body: &str, at: Option<u64>| Note {
            body: body.into(),
            author: ada.clone(),
            created_at: "2026-12-04T10:00:00Z".into(),
            resolvable: at.is_some(),
            position: at.map(|line| crate::api::Position {
                new_path: Some("src/app/main.rs".into()),
                new_line: Some(line),
                head_sha: Some("abc".into()),
                ..Default::default()
            }),
            ..Note::default()
        };
        shown.discussions = Some(vec![
            Discussion {
                id: "d1".into(),
                notes: vec![
                    note("Pourquoi pas `renamed()` ?", Some(2)),
                    note("Oui, **mieux**.", None),
                ],
            },
            Discussion {
                id: "d2".into(),
                notes: vec![note("Très bien.", None)],
            },
        ]);
        shown.request.description = Some("## But\n\n- un\n- deux".into());
        let run = |id: u64, status: &str| Pipeline {
            id,
            status: status.into(),
            reference: "poc/sound2video".into(),
            sha: "85a74e3e463bc25b".into(),
            created_at: "2026-12-04T10:00:00Z".into(),
            ..Pipeline::default()
        };
        shown.pipelines = vec![run(9001, "success")];
        shown.approvals = Some(crate::api::Approvals {
            approvals_left: Some(1),
            approved_by: vec![crate::api::ApprovedBy { user: bob.clone() }],
            ..Default::default()
        });
        shown.request.reviewers = vec![bob.clone()];
        state.requests = Some(requests);
        state.more = [true, false, false];
        state.people = Some(vec![ada.clone(), bob.clone()]);
        state.labels = vec!["audio".into(), "poc".into(), "ui".into()];
        write("files", &state);
        let shown = state.shown.as_mut().unwrap();
        shown.spot = Some(Spot {
            line: crate::api::Line {
                old_path: "src/app/main.rs".into(),
                new_path: "src/app/main.rs".into(),
                old: None,
                new: Some(2),
            },
            text: String::new(),
        });
        write("line", &state);
        state.shown.as_mut().unwrap().part = Part::Discussion;
        write("discussion", &state);
        state.shown.as_mut().unwrap().part = Part::Overview;
        write("overview", &state);
        let m = &state.shown.as_ref().unwrap().request;
        let edit = Edited {
            title: m.title.clone(),
            description: m.description.clone().unwrap_or_default(),
            target: m.target_branch.clone(),
            reviewers: m.reviewers.clone(),
            labels: m.labels.clone(),
        };
        state.shown.as_mut().unwrap().edit = Some(edit);
        write("edit", &state);
        state.new = Some(NewMergeRequest {
            title: "Sécuriser l'export".into(),
            source: "topic".into(),
            target: "main".into(),
            ..NewMergeRequest::default()
        });
        state.new_open = true;
        write("new", &state);
        state.tab = Tab::Pipelines;
        state.pipelines = Some(vec![
            run(9002, "running"),
            run(9001, "success"),
            run(9000, "failed"),
        ]);
        let job = |id: u64, stage: &str, name: &str, status: &str| Job {
            id,
            stage: stage.into(),
            name: name.into(),
            status: status.into(),
            duration: Some(42.0),
            ..Job::default()
        };
        state.pipeline = Some(Run {
            id: 9002,
            jobs: Some(vec![
                job(3, "deploy", "staging", "manual"),
                job(2, "test", "unit", "running"),
                job(1, "test", "lint", "success"),
            ]),
            bridges: vec![Bridge {
                id: 4,
                stage: "deploy".into(),
                name: "docs".into(),
                status: "success".into(),
                downstream_pipeline: Some(crate::api::Downstream {
                    id: 9003,
                    status: "running".into(),
                    ..Default::default()
                }),
            }],
            from: vec![8999],
            ..Run::default()
        });
        write("pipelines", &state);
        state.run_form = true;
        state.run_ref = "staging".into();
        state.run_variables = "DEPLOY=true".into();
        write("run", &state);
        state.tab = Tab::Tags;
        state.tags = Some(vec![
            Tag {
                name: "v1.2.0".into(),
                message: Some("Version 1.2".into()),
                protected: true,
                commit: crate::api::Commit {
                    short_id: "85a74e3e".into(),
                    title: "Release 1.2".into(),
                },
            },
            Tag {
                name: "v1.1.0".into(),
                ..Tag::default()
            },
        ]);
        state.tag = Some("v1.2.0".into());
        state.releases = vec![Release {
            tag_name: "v1.2.0".into(),
            name: Some("Ardoise 1.2".into()),
            description: Some("## Nouveautés\n\n- le diff\n- les pipelines".into()),
            released_at: Some("2026-12-04T10:00:00Z".into()),
            assets: crate::api::Assets {
                links: vec![crate::api::Asset {
                    name: "app.AppImage".into(),
                    url: "https://x/app".into(),
                }],
            },
            ..Release::default()
        }];
        write("tags", &state);
        state.release_form = Some(ReleaseForm {
            tag: "v1.1.0".into(),
            name: "v1.1.0".into(),
            ..ReleaseForm::default()
        });
        write("release", &state);
        state.tag_form = true;
        write("tag_new", &state);
    }

    #[test]
    fn the_comments_show_who_said_what_and_where() {
        let mut state = ready();
        let note = |body: &str, system| Note {
            body: body.into(),
            system,
            resolvable: !system,
            author: User {
                id: 1,
                username: "ada".into(),
                name: "Ada".into(),
            },
            position: Some(crate::api::Position {
                new_path: Some("src/a.rs".into()),
                new_line: Some(12),
                ..Default::default()
            }),
            ..Note::default()
        };
        state.shown = Some(Shown {
            request: request(),
            discussions: Some(vec![
                Discussion {
                    id: "d1".into(),
                    notes: vec![note("rename this", false)],
                },
                Discussion {
                    id: "d2".into(),
                    notes: vec![note("added 1 commit", true)],
                },
            ]),
            part: Part::Discussion,
            ..Shown::default()
        });
        let said = drawn(&state);
        assert!(said.contains("rename this") && said.contains("src/a.rs:12"));
        assert!(said.contains("resolve:d1"));
        assert!(
            !said.contains("added 1 commit"),
            "GitLab's own lines are left"
        );
    }

    #[test]
    fn a_manual_job_and_a_tag_to_delete_ask_first() {
        let mut state = ready();
        state.tab = Tab::Pipelines;
        state.pipeline = Some(Run {
            id: 3,
            jobs: Some(vec![Job {
                id: 8,
                status: "manual".into(),
                ..Job::default()
            }]),
            ..Run::default()
        });
        assert!(drawn(&state).contains("confirm:job:play:8"));
        state.tab = Tab::Tags;
        state.tags = Some(vec![Tag {
            name: "v1".into(),
            ..Tag::default()
        }]);
        assert!(!drawn(&state).contains("confirm:tag:delete"), "none picked");
        state.tag = Some("v1".into());
        assert!(drawn(&state).contains("confirm:tag:delete:v1"));
    }

    /// The panel with a merge request changed by `change`.
    fn with(change: fn(&mut Shown)) -> String {
        let mut state = with_files();
        change(state.shown.as_mut().unwrap());
        drawn(&state)
    }

    #[test]
    fn the_merge_says_what_the_merge_request_and_the_project_want() {
        let mut state = ready();
        let mut shown = Shown {
            request: MergeRequest {
                squash: true,
                force_remove_source_branch: Some(true),
                ..request()
            },
            ..Shown::default()
        };
        let on = |state: &State, shown: &Shown| {
            merge_options(state, shown)
                .iter()
                .map(|o| (o.action, o.on, o.fixed))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            on(&state, &shown),
            [("merge_squash", true, false), ("merge_remove", true, false)]
        );
        state.squash_rule = "never".into();
        shown.request.squash_on_merge = Some(false);
        shown.request.detailed_merge_status = Some("ci_still_running".into());
        assert_eq!(
            on(&state, &shown),
            [
                ("merge_squash", false, true),
                ("merge_remove", true, false),
                ("merge_later", false, false)
            ]
        );
    }

    #[test]
    fn a_draft_is_made_ready_and_an_automatic_merge_is_cancelled() {
        let said = with(|m| m.request.draft = true);
        assert!(said.contains("\"mr:ready\"") && !said.contains("\"mr:draft\""));
        let said = with(|m| m.request.merge_when_pipeline_succeeds = true);
        assert!(said.contains("mr:auto_cancel") && !said.contains("confirm:mr:merge"));
        assert!(said.contains("\"mr:draft\""));
    }

    #[test]
    fn who_approved_is_said_and_mine_is_taken_back() {
        let said = with(|m| {
            m.approvals = Some(crate::api::Approvals {
                user_has_approved: true,
                approved_by: vec![crate::api::ApprovedBy {
                    user: User {
                        username: "ada".into(),
                        ..User::default()
                    },
                }],
                ..Default::default()
            });
        });
        assert!(said.contains("mr:unapprove") && !said.contains("mr:approve"));
        assert!(said.contains(&*t!("gl.approved_by", who = "ada")));
        // Not mine to approve.
        let said = with(|m| {
            m.approvals = Some(crate::api::Approvals {
                user_can_approve: Some(false),
                ..Default::default()
            });
        });
        assert!(!said.contains("mr:approve") && !said.contains("mr:unapprove"));
    }

    #[test]
    fn behind_its_target_it_can_be_rebased() {
        assert!(!with(|_| {}).contains("confirm:mr:rebase"));
        assert!(with(|m| m.request.diverged_commits_count = Some(2)).contains("confirm:mr:rebase"));
        let said = with(|m| m.request.detailed_merge_status = Some("need_rebase".into()));
        assert!(said.contains("confirm:mr:rebase"));
    }

    #[test]
    fn a_thread_is_beside_its_line_and_the_line_is_commented_under_the_diff() {
        let mut state = with_files();
        let shown = state.shown.as_mut().unwrap();
        let note = |head: &str| Note {
            body: "rename this".into(),
            position: Some(crate::api::Position {
                new_path: Some("src/app/main.rs".into()),
                new_line: Some(2),
                head_sha: Some(head.into()),
                ..Default::default()
            }),
            ..Note::default()
        };
        shown.discussions = Some(vec![Discussion {
            id: "d1".into(),
            notes: vec![note("abc")],
        }]);
        let said = drawn(&state);
        assert!(said.contains("\"notes\":[{\"line\":2") && said.contains("pdiff:comment"));
        assert!(!said.contains("reply:open:d1"), "in short only");
        let shown = state.shown.as_mut().unwrap();
        shown.spot = Some(Spot {
            line: crate::api::Line {
                old_path: "src/app/main.rs".into(),
                new_path: "src/app/main.rs".into(),
                old: None,
                new: Some(2),
            },
            text: "why?".into(),
        });
        let said = drawn(&state);
        assert!(said.contains("reply:open:d1") && said.contains("spot:send"));
        // Another file: the line is not there.
        state.shown.as_mut().unwrap().file = 0;
        assert!(!drawn(&state).contains("spot:send"));
        // Said of an older diff: only in the discussion, as such.
        let shown = state.shown.as_mut().unwrap();
        shown.file = 1;
        shown.discussions.as_mut().unwrap()[0].notes = vec![note("old")];
        assert!(!drawn(&state).contains("\"notes\":[{"));
        state.shown.as_mut().unwrap().part = Part::Discussion;
        let said = drawn(&state);
        assert!(said.contains(&*t!("gl.outdated")) && !said.contains("spot:thread:"));
    }

    #[test]
    fn a_server_that_does_not_answer_is_tried_again_without_asking_for_a_token() {
        let mut state = ready();
        state.link = Link::Unreachable("timeout".into());
        let said = drawn(&state);
        assert!(said.contains("timeout") && said.contains("\"refresh\""));
        assert!(!said.contains("\"secret\":true"));
    }

    #[test]
    fn a_release_is_shown_with_its_tag_even_when_the_tag_is_not_listed() {
        let mut state = ready();
        state.tab = Tab::Tags;
        state.tags = Some(vec![Tag {
            name: "v2".into(),
            ..Tag::default()
        }]);
        state.releases = vec![Release {
            tag_name: "v1".into(),
            description: Some("the first one".into()),
            ..Release::default()
        }];
        state.tag = Some("v2".into());
        let said = drawn(&state);
        assert!(said.contains("\"id\":\"v1\"") && !said.contains("the first one"));
        assert!(!said.contains("confirm:release:delete"));
        state.tag = Some("v1".into());
        let said = drawn(&state);
        assert!(said.contains("the first one") && said.contains("confirm:release:delete:v1"));
    }

    #[test]
    fn a_child_pipeline_is_opened_here_when_it_is_of_this_project() {
        let mut state = ready();
        state.tab = Tab::Pipelines;
        state.project_id = 7;
        let child = |project_id| Bridge {
            downstream_pipeline: Some(crate::api::Downstream {
                id: 12,
                project_id,
                web_url: "https://x/12".into(),
                ..Default::default()
            }),
            ..Bridge::default()
        };
        state.pipeline = Some(Run {
            id: 3,
            jobs: Some(Vec::new()),
            bridges: vec![child(7)],
            from: vec![2],
            ..Run::default()
        });
        let said = drawn(&state);
        assert!(said.contains("pipeline:child:12") && said.contains("pipeline:back"));
        state.pipeline.as_mut().unwrap().bridges = vec![child(8)];
        let said = drawn(&state);
        assert!(!said.contains("pipeline:child:12") && said.contains("open:https://x/12"));
    }

    #[test]
    fn a_fork_is_looked_at_as_itself_or_as_the_project_it_is_of() {
        let mut state = ready();
        assert!(!drawn(&state).contains("project:as:"));
        let here = state.checkout.as_ref().unwrap().project.clone();
        state.parent = Some(Project {
            path: "team/b".into(),
            ..here
        });
        let said = drawn(&state);
        assert!(said.contains("project:as:a/b") && said.contains("project:as:team/b"));
    }
}
