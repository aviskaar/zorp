use tempfile::tempdir;
use zorp_web::{find_ui, serve, ServeOptions};

#[tokio::test]
async fn serve_binds_ephemeral_port() {
    let options = ServeOptions {
        bind: "127.0.0.1".to_string(),
        port: 0,
        token: None,
        ui_dir: None,
        workspace: None,
        allow_origin: Vec::new(),
    };

    let running = serve(options).await.expect("serve should bind port 0");
    assert_ne!(running.addr.port(), 0);
    assert_eq!(running.addr.ip(), std::net::Ipv4Addr::new(127, 0, 0, 1));
    running.handle.abort();
}

#[test]
fn find_ui_uses_the_directory_it_was_given() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html></html>").unwrap();

    let found = find_ui(Some(dir.path().to_path_buf()));
    assert_eq!(found.as_deref(), Some(dir.path()));
}
