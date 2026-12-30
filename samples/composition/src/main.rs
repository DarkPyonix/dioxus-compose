//! The desktop program. The shell and the editor are in the library beside this, where the
//! tests reach them too.

// A window application rather than a console one: without this, double clicking the
// executable on Windows opens a terminal beside the window.
#![windows_subsystem = "windows"]

fn main() {
    sample_composition::launch();
}
