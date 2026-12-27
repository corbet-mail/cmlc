// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! The program on a throwaway server and on an inventory, with made-up mail.

// the server and its mail are those of `cmlb`'s tests: they should move into one place
#[path = "../../../cmlb/tests/it/fill.rs"]
mod fill;
#[allow(dead_code)]
#[path = "../../../cmlb/tests/it/stalwart.rs"]
mod stalwart;

mod compare;
mod measure;
mod program;
mod signin;
