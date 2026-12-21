use crate::price::{sum, Money};

pub struct Cart {
    items: Vec<u32>,
}

impl Cart {
    pub fn new() -> Self {
        Cart { items: Vec::new() }
    }

    pub fn add(&mut self, item: u32) {
        self.items.push(item);
        self.log("add");
    }

    pub fn total(&self) -> Money {
        sum(&self.items)
    }

    fn log(&self, what: &str) {
        let _ = what;
    }
}
