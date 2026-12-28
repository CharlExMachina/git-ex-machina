<img width="1040" height="426" alt="Asset-2@2x" src="https://github.com/user-attachments/assets/7c6119f2-be00-4f33-b977-e90f444e8ae2" />


# Git Ex Machina

A clean, no-nonsense Git GUI client, plus a no-nonsense, simple-to-use CLI. It lets you manage your repos, review PRs, clone projects, push, pull, and do everything else you'd expect from a Git client, with world-class performance. It's stress-tested to handle your biggest repos.

For macOS and Linux.

![Git Ex Machina](docs/first-look.png)

## Install

On Linux, download `git-ex-machina-x86_64.AppImage` from the [latest release](https://github.com/CharlExMachina/git-ex-machina/releases/latest), make it executable and run it. Keep it somewhere you can write to, such as `~/Applications`: it checks for a newer version when it starts, offers it in the corner of the sidebar, and replaces itself once you take it. It needs `git` installed. Launching the AppImage refreshes its desktop icon and window association for your account.

On a Mac with Apple silicon, download `git-ex-machina-aarch64.dmg` from the same release, open it, and drag Git Ex Machina onto Applications. It's signed and notarized by Apple, so macOS opens it after asking once whether you meant to open an app from the internet. It uses the `git` that comes with Apple's command line tools (`xcode-select --install`). On the Mac, updating means downloading the new release yourself, for now.

Releases come from a `vX.Y.Z` tag: `.github/workflows/release.yml` builds the AppImage with `cargo xtask appimage` and the disk image with `cargo xtask macapp`, then publishes both with the tag's message as their notes (Tag a release in the app writes them), which the app shows when it offers the update.

## Clone a repository

Choose **Clone repository** on the welcome screen or from the sidebar’s **+** menu. If you’re signed in to GitHub, search the repositories your account can access. Use **Enter URL** for a different remote. The window shows the address and local destination before you clone.

Repositories clone over HTTPS by default. Your GitHub sign-in is all you need to clone, fetch, pull and push private repositories on GitHub. To use your SSH keys instead, choose **SSH** at the bottom of the window or paste an SSH address. A repository you already have keeps the address it has; you can switch it in its settings, under **Remotes**.

## Open work

Run `gxm work [PATH]` to see the reviews waiting for you, your open pull requests and the worktrees without a pull request. Each group lists the oldest work first. Stacked pull requests use their own base branches. A pull request is offered as ready to merge only when GitHub would merge it; until then, the list says what it's waiting for. A worktree on a drive that isn't connected is listed as unavailable. Local checkouts still appear when you're signed out or GitHub is unreachable. If a GitHub request fails, the command also prints the error to stderr and exits with a nonzero status.

## Coding agents

Choose Codex or Claude Code in **App settings → Agents** on the welcome screen or at the foot of the sidebar. In **Resolve conflicts**, choose **Ask agent to solve** to work through the remaining conflicts, then review the changes before committing. The [agent guide](docs/agents.md) covers profiles, permissions and terminal commands.

## Contributions

I'm not accepting contributions right now, except from people I've specifically authorized to contribute to this project. If you're thinking of contributing, don't, unless you're someone I've told is free to contribute. You know who you are.

I do accept issues. If they're usability bugs or the app not working right, I'll do my best to work on them. I also accept ideas in the Issues tab, if they fit my vision for this project. But if you open a pull request and you're not one of the people I've allowed to contribute to this repo, I'll close it right away.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. The bundled fonts (Hanken Grotesk and Geist Mono) are under the SIL Open Font License; their licenses are in `crates/gxm-app/assets/fonts/`.
