mod env;
mod server;

#[no_mangle]
pub extern "C" fn zorp_bridge_repair_path() -> i32 {
    if env::repair_path() {
        0
    } else {
        -1
    }
}

#[no_mangle]
pub extern "C" fn zorp_bridge_start_server(requested_port: u16, out_port: *mut u16) -> i32 {
    if out_port.is_null() {
        return -1;
    }

    match server::start_background_server(requested_port) {
        Ok(addr) => {
            unsafe {
                *out_port = addr.port();
            }
            0
        }
        Err(err) => {
            eprintln!("zorp_bridge_start_server error: {err}");
            -1
        }
    }
}

#[no_mangle]
pub extern "C" fn zorp_bridge_stop_server() {
    server::stop_server();
}
