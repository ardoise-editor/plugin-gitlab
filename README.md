# GitLab — an Ardoise Editor plugin

GitLab (gitlab.com or your own server) in [Ardoise Editor](https://github.com/ardoise-editor/ardoise), as a tab of the Git panel. It works with or without the Git plugin, and needs `git` and Ardoise 2.21 or later.

- **Merge requests**: the open, merged or closed ones, everyone's, mine or those to review, searched by words or number; make one from the branch checked out (from a fork too), with its reviewers and labels; read one with its description, its files and their diffs in the panel, its discussions (comment a line of the diff, answer, resolve), its approvals and its pipelines; edit it, mark it as draft or ready, approve, rebase, merge (squash and deletion of the source branch start as the merge request says; at once, or by itself as soon as it can be), close, reopen, delete; check out its branch.
- **Pipelines**: the latest ones, their jobs, logs and child pipelines; run one on a branch or a tag, with variables and inputs; retry, cancel, delete; retry, cancel or start a job.
- **Tags and releases**: list, create (annotated with a message), delete a tag; publish a release of it, edit or delete it.

The diff of a merge request is the one of the Git panel: side by side or unified, the next and previous change and file, more context up to the whole file, blanks ignored, the file opened in the editor.

The “+” of a line pointed at, a click on its number or its right-click menu comment it; a line with a discussion has a mark there.

The project on show is the one of the file in front; the menu of its name switches to another of the projects open in the editor. A file of another forge leaves it on show. For a fork, the same menu switches to the project it is a fork of, and remembers it. It is the one of the remote on GitLab, `origin` first. When the remotes are on another forge (GitHub, Bitbucket…), the panel says so: no token is asked for, and none is sent there. For each server a personal access token with the `api` scope is asked for in the panel. It is kept in the system keychain (or a file only you can read when there is none) and **sent only to the server you typed it for**, over HTTPS.

A remote reached by a name of `~/.ssh/config` is looked at as the server it stands for. A name can have a token of its own, given in the settings: one for each account on the same server.

Everything opens in the browser too: the project, a merge request, a pipeline, a job, a tag, a release.

Merging asks GitLab for the commit you saw: if the branch moved since, GitLab refuses.

Deleting a merge request is allowed by GitLab to owners and administrators only; others close it.

## Build

```sh
cargo test
cargo build --release && mkdir -p bin && cp target/release/gitlab bin/
```

## License

MIT
