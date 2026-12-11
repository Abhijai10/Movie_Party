#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Chrome and Edge launch the executable named in the host manifest with the
    // extension origin as the first argument. That launch is the companion
    // bridge, not the cinema: it must never open a window.
    let args: Vec<String> = std::env::args().collect();
    if movie_party_lib::companion::stdio::host_mode_requested(&args) {
        movie_party_lib::companion::stdio::serve();
        return;
    }
    movie_party_lib::run();
}
