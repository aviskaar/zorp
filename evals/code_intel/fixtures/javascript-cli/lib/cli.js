const fmt = require("./format");
const { row } = require("./format");

class Table {
  constructor(rows) {
    this.rows = rows;
  }

  render() {
    return this.rows.map((r) => row(r)).join("\n") + this.footer();
  }

  footer() {
    return fmt.pad("end", 1);
  }
}

function main(argv) {
  const t = new Table([argv]);
  console.log(t.render());
}

module.exports = { main };
