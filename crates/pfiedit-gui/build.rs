//! The texts in locales/*.yml are built into the program by `rust_i18n::i18n!`, which reads them while
//! compiling. Cargo does not know about files read that way: tell it, so that changing a text rebuilds.

fn main() {
    println!("cargo:rerun-if-changed=locales");
}
