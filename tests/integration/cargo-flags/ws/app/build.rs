fn main() {
    println!("cargo:warning=buildrs-cfg-aros_paths={:?}", std::env::var("CARGO_CFG_AROS_PATHS"));
    cc::Build::new().file("src/c.c").compile("appc");
    cc::Build::new().cpp(true).cpp_link_stdlib(None).file("src/cxx.cc").compile("appcxx");
}
