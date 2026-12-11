//! Movie Party native messaging host.
//!
//! A thin standalone entry point over the same bridge the application binary
//! runs when a browser launches it (see `movie_party_lib::companion::stdio`).
//! Kept as its own binary for development and for users whose browser insists on
//! a host outside the app bundle; the packaged app registers itself, because a
//! bundle that ships a second executable would also have to keep the two in step.

fn main() {
    movie_party_lib::companion::stdio::serve();
}
