use proc_macro::TokenStream;
#[proc_macro]
pub fn mark(_: TokenStream) -> TokenStream {
    if cfg!(aros_paths = "dos") || cfg!(aros_paths = "unix") { "\"MARK-PM-leaked\"" } else { "\"MARK-PM-clean\"" }.parse().unwrap()
}
