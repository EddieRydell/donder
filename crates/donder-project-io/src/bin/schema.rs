use donder_project_io::codec::schema;

fn main() -> std::io::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .expect("expected schema destination path");
    fs_err::write(path, schema())
}

#[test]
fn field_inventory_is_current() {
    assert_eq!(
        include_str!("../../../../docs/spec/schema.md").replace("\r\n", "\n"),
        schema(),
        "run pnpm generate:schema"
    );
}
