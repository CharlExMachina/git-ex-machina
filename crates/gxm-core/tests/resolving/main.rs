//! Resolving conflicts in a small repository, with real git: what it must never do ([`safety`]),
//! the kinds of file that make it hard ([`files`]), and what happens when something goes wrong
//! or someone else is at work in the same worktree ([`trouble`]).

mod files;
mod fixture;
mod safety;
mod trouble;
