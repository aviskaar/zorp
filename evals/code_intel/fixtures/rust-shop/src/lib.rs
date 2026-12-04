pub mod cart;
pub mod price;

use cart::Cart;
use price::{apply_discount as discount, Money};

pub fn checkout(items: &[u32]) -> Money {
    let mut cart = Cart::new();
    for i in items {
        cart.add(*i);
    }
    let total = cart.total();
    discount(total, 10)
}

pub fn quick_total(items: &[u32]) -> Money {
    price::sum(items)
}
