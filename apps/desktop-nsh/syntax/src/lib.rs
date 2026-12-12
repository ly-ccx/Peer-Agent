//! Original lab syntax, no upstream two-face source, dumps, themes or grammars.
pub mod syntax {
    use syntect::parsing::{SyntaxDefinition, SyntaxSet, SyntaxSetBuilder};
    pub fn extra_newlines() -> SyntaxSet {
        let mut builder = SyntaxSetBuilder::new();
        builder.add_plain_text_syntax();
        builder.add(
            SyntaxDefinition::load_from_str(include_str!("rust.yaml"), true, None)
                .expect("embedded Rust subset"),
        );
        builder.build()
    }
    #[test]
    fn only_lab_syntax() {
        let grammars = extra_newlines();
        assert_eq!(grammars.syntaxes().len(), 2);
        assert!(grammars.find_syntax_by_extension("rs").is_some());
    }
}
