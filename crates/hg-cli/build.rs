//! The build script for `hgem`. With the feature `serve` (IDX-19) it compiles
//! `proto/hiddengems.proto` into tonic client and server code. Cargo passes the crate's feature
//! cfgs to build scripts, so other builds never need protoc.

fn main() {
    // System sound needs functions from macOS 14.2. Linked weakly, `hgem` still starts on an
    // older one, where it records the microphone only.
    #[cfg(feature = "audio")]
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,CoreAudio");
    }
    // The libraries of llama.cpp are in the folder of the program. Windows looks there by itself.
    #[cfg(feature = "llama-modules")]
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path"),
        // The old kind of tag, which also counts for what those libraries load themselves.
        Ok("linux") => {
            println!("cargo:rustc-link-arg-bins=-Wl,--disable-new-dtags,-rpath,$ORIGIN")
        }
        _ => {}
    }
    #[cfg(feature = "serve")]
    {
        tonic_prost_build::configure()
            .compile_protos(&["proto/hiddengems.proto"], &["proto"])
            .expect("compiling hiddengems.proto (protoc on PATH?)");
    }
    #[cfg(not(feature = "serve"))]
    {
        // No gRPC generation: keep `cargo check`/`build` default runs protoc-free.
    }
}
