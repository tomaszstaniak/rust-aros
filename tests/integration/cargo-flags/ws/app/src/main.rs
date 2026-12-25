extern "C" { fn app_define() -> i32; fn cxx_define() -> i32; }
#[cfg(aros_paths = "dos")]
const M: &str = "MARK-APP-dos";
#[cfg(not(aros_paths = "dos"))]
const M: &str = "MARK-APP-notdos";
#[cfg(getrandom_backend = "custom")]
const G: &str = "MARK-getrandom-custom";
#[cfg(not(getrandom_backend = "custom"))]
const G: &str = "MARK-getrandom-none";
fn main() {
    println!("{} {} {} {} {} {}", M, G, dep::mark(), pm::mark!(), file!(), unsafe { app_define() + cxx_define() + libc::getpid() as i32 });
}
