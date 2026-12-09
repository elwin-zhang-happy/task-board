// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Reduce heap fragmentation and hand idle pages back to the OS promptly.
// Only Linux/macOS use jemalloc; Windows and mobile keep the system allocator.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() {
    lighthouse_task_board_lib::run()
}
