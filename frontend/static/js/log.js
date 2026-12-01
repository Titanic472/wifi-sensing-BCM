// Log zdarzeń: najnowsze na górze, ograniczona liczba pozycji, wstawianie partiami w rAF.

const timeFormat = new Intl.DateTimeFormat("pl-PL", {
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hour12: false,
});

export class EventLog {
  constructor(list, { max = 200 } = {}) {
    this.list = list;
    this.max = max;
    this.pending = [];
    this.empty = null;
    this.showEmpty();
  }

  showEmpty() {
    this.empty = document.createElement("li");
    this.empty.className = "log-empty";
    this.empty.textContent = "Brak zdarzeń";
    this.list.replaceChildren(this.empty);
  }

  reset() {
    this.pending.length = 0;
    this.showEmpty();
  }

  add(entry) {
    this.pending.push(entry);
    // Karta w tle nie rysuje (rAF wstrzymany), więc kolejka też musi być ograniczona
    if (this.pending.length > this.max * 2) this.pending.splice(0, this.pending.length - this.max);
  }

  // Wywoływać w requestAnimationFrame
  flush() {
    if (!this.pending.length) return;
    if (this.empty) {
      this.empty.remove();
      this.empty = null;
    }
    const items = this.pending.length > this.max ? this.pending.slice(-this.max) : this.pending;
    const frag = document.createDocumentFragment();
    for (let i = items.length - 1; i >= 0; i--) frag.appendChild(this.item(items[i]));
    this.list.prepend(frag);
    this.pending.length = 0;
    while (this.list.childElementCount > this.max) this.list.lastElementChild.remove();
  }

  item(e) {
    const li = document.createElement("li");
    li.className = `log-item lv-${e.level || "info"}`;
    const time = document.createElement("time");
    const date = new Date(e.t * 1000);
    time.dateTime = date.toISOString();
    time.textContent = timeFormat.format(date);
    const dot = document.createElement("i");
    dot.setAttribute("aria-hidden", "true");
    const text = document.createElement("p");
    text.textContent = e.text;
    li.append(time, dot, text);
    return li;
  }
}
