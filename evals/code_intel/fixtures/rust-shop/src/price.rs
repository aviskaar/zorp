pub type Money = u64;

pub fn sum(items: &[u32]) -> Money {
    items.iter().map(|i| to_money(*i)).sum()
}

fn to_money(i: u32) -> Money {
    i as Money
}

pub fn apply_discount(total: Money, percent: u64) -> Money {
    total - percent_of(total, percent)
}

fn percent_of(total: Money, percent: u64) -> Money {
    total * percent / 100
}
