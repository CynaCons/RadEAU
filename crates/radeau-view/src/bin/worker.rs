//! Stand-alone jq worker, used by the tests (the app runs its own executable
//! with `--radeau-view-worker` instead).
fn main() {
    std::process::exit(radeau_view::worker_main());
}
