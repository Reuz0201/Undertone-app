// без чёрного окна консоли в релизе
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    undertone_lib::run()
}
