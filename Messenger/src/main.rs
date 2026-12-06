/// What the `schema` tool answers: the tables `query` reads, as SQL,
/// baked in when Messenger is compiled.
#[expect(dead_code, reason = "the schema tool is not written yet")]
const SCHEMA: &str = include_str!("schema.sql");

fn main() {
    println!("Hello, world!");
}
