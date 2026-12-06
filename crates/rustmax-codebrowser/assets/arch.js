// Concept map interaction: select a box to focus it and fill the panel,
// toggle edge kinds, zoom.
// `ITEMS` is set by the page: one entry per box, in the order of their `data-id`.

(function () {
  const map = document.getElementById("map");
  const panel = document.getElementById("panel");
  const nodes = Array.from(map.querySelectorAll(".n"));
  const edges = Array.from(map.querySelectorAll(".e"));
  const hint = panel.innerHTML;

  function el(tag, attrs, text) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) e.setAttribute(k, v);
    if (text != null) e.textContent = text;
    return e;
  }

  // A related node: shown ones focus on the map, others link to their source if there is one.
  function link(entry) {
    const [name, shown, href] = entry;
    if (shown != null) {
      const a = el("a", { class: "focus shown", tabindex: "0" }, name);
      a.addEventListener("click", () => select(shown));
      a.addEventListener("keydown", (e) => { if (e.key === "Enter") select(shown); });
      return a;
    }
    if (href) return el("a", { href }, name);
    return el("span", {}, name);
  }

  function fill(id) {
    const item = ITEMS[id];
    panel.replaceChildren();
    panel.append(el("h2", {}, item.name));
    panel.append(el("div", { class: "path" }, item.path));
    const meta = el("div", { class: "meta" });
    meta.append(item.crate ? `${item.role} in ${item.crate}` : item.role);
    if (item.loc) {
      meta.append(" · ");
      meta.append(item.href ? el("a", { href: item.href }, item.loc) : item.loc);
    }
    if (item.doc) {
      meta.append(" · ");
      meta.append(el("a", { href: item.doc }, "docs"));
    }
    panel.append(meta);
    if (item.summary) panel.append(el("p", {}, item.summary));
    if (item.tree) {
      const holds = el("div", { class: "why" });
      holds.append(el("a", { href: item.tree }, "What it holds"));
      panel.append(holds);
    }
    if (item.why) panel.append(el("div", { class: "why" }, `Ranked for: ${item.why}`));
    if (item.runs && item.runs.length) panel.append(el("div", { class: "why" }, `Runs in: ${item.runs.join(", ")}`));
    for (const group of item.groups) {
      panel.append(el("h3", {}, `${group.title} (${group.total})`));
      const ul = el("ul");
      for (const entry of group.links) {
        const li = el("li");
        li.append(link(entry));
        ul.append(li);
      }
      if (group.total > group.links.length) {
        ul.append(el("li", { class: "more" }, `and ${group.total - group.links.length} more`));
      }
      panel.append(ul);
    }
  }

  function select(id) {
    map.classList.add("focus");
    for (const n of nodes) n.classList.remove("sel", "nb");
    for (const e of edges) {
      const on = e.dataset.from == id || e.dataset.to == id;
      e.classList.toggle("on", on);
      if (on) {
        nodes[e.dataset.from].classList.add("nb");
        nodes[e.dataset.to].classList.add("nb");
      }
    }
    nodes[id].classList.add("sel");
    fill(id);
    nodes[id].scrollIntoView({ block: "nearest", inline: "nearest", behavior: "smooth" });
  }

  function clear() {
    map.classList.remove("focus");
    for (const n of nodes) n.classList.remove("sel", "nb");
    for (const e of edges) e.classList.remove("on");
    panel.innerHTML = hint;
  }

  for (const n of nodes) {
    n.addEventListener("click", (event) => {
      event.stopPropagation();
      select(Number(n.dataset.id));
    });
  }
  map.addEventListener("click", clear);
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") clear(); });

  for (const box of document.querySelectorAll("input[data-kind]")) {
    const apply = () => map.classList.toggle(`hide-${box.dataset.kind}`, !box.checked);
    box.addEventListener("change", apply);
    apply();
  }

  const natural = { w: Number(map.dataset.width), h: Number(map.dataset.height) };
  let scale = 1;
  function zoom(to) {
    scale = Math.min(4, Math.max(0.2, to));
    map.setAttribute("width", Math.round(natural.w * scale));
    map.setAttribute("height", Math.round(natural.h * scale));
  }
  function fit() {
    const canvas = document.getElementById("canvas");
    // Never so small the labels cannot be read; scroll instead.
    zoom(Math.max(0.8, Math.min(1, (canvas.clientWidth - 24) / natural.w)));
  }
  for (const b of document.querySelectorAll("button[data-zoom]")) {
    b.addEventListener("click", () => {
      if (b.dataset.zoom === "in") zoom(scale * 1.25);
      else if (b.dataset.zoom === "out") zoom(scale / 1.25);
      else fit();
    });
  }
  fit();

  // A link to `#node-N` selects the box of node `N`, if this page has one.
  function selectFromHash() {
    const m = /^#node-(\d+)$/.exec(window.location.hash);
    if (!m) return;
    const id = ITEMS.findIndex((item) => item.node === Number(m[1]));
    if (id >= 0) select(id);
  }
  window.addEventListener("hashchange", selectFromHash);
  selectFromHash();
})();
