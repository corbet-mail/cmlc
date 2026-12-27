// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! The program on a throwaway server and on an inventory, with made-up mail.

// `fill` and `stalwart` are copies of the files of the same name in `cmlb`'s tests: a git pin brings the
// library, not its tests. A change belongs in both.
mod fill;
#[allow(dead_code)]
mod stalwart;

mod click;
mod compare;
mod measure;
mod program;
mod signin;
