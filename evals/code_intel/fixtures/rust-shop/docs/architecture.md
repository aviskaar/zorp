# Shop

How a checkout moves through the crate.

```mermaid
flowchart TD
    checkout[Checkout] --> cart[Cart]
    cart -->|totals with| pricing[Price]
    checkout --> pricing
    checkout --> payments[Payment Gateway]
```
