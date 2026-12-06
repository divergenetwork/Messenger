/// What the `sql_schema` tool answers: the tables `sql_query` reads, as SQL,
/// baked in when Messenger is compiled.
#[expect(dead_code, reason = "the sql_schema tool is not written yet")]
const SCHEMA: &str = include_str!("schema.sql");

fn main() {
    println!("Hello, world!");
}
