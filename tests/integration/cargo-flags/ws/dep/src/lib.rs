#[cfg(aros_paths = "dos")]
pub fn mark() -> &'static str { concat!("MARK-DEP-dos ", file!()) }
#[cfg(not(aros_paths = "dos"))]
pub fn mark() -> &'static str { concat!("MARK-DEP-notdos ", file!()) }
