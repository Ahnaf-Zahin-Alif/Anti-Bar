fn main() {
    if std::env::var_os("CARGO_FEATURE_TAURI_APP").is_some() {
        if std::env::var("PROFILE").as_deref() != Ok("release")
            && !std::path::Path::new("target/release/anti-bar-native.exe").exists()
        {
            let empty_res = r#"{"bundle":{"resources":[]}}"#;
            std::env::set_var("TAURI_CONFIG", empty_res);
            println!("cargo:rustc-env=TAURI_CONFIG={empty_res}");
        }
        tauri_build::build();
    }
}
