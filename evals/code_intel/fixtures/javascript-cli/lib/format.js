function pad(s, n) {
  return s + " ".repeat(n);
}

function row(cells) {
  return cells.map((c) => pad(c, 2)).join("|");
}

module.exports = { pad, row };
