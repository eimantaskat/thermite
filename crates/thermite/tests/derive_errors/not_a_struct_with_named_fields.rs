use thermite::Model;

#[derive(Model)]
enum Shape {
    Point,
    Circle(f64),
}

#[derive(Model)]
struct Pair(i64, i64);

fn main() {}
