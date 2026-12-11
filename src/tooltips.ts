// Native `title` tooltips in the webview are clipped at the window edge. This replaces them with one
// tooltip element that is kept inside the window. The title moves to data-tip while hovered, so the
// native one never shows, and goes back afterwards.
const DELAY = 450;

let tip: HTMLDivElement | null = null;
let current: HTMLElement | null = null;
let timer = 0;

function restore() {
  window.clearTimeout(timer);
  if (current?.dataset.tip !== undefined) {
    if (!current.hasAttribute("title")) current.setAttribute("title", current.dataset.tip);
    delete current.dataset.tip;
  }
  current = null;
  tip?.classList.remove("on");
}

function show(el: HTMLElement) {
  if (!document.contains(el) || !el.dataset.tip) return;
  tip ??= Object.assign(document.createElement("div"), { className: "ot-tip", role: "tooltip" });
  if (!tip.isConnected) document.body.appendChild(tip);
  tip.textContent = el.dataset.tip;
  const r = el.getBoundingClientRect();
  const t = tip.getBoundingClientRect();
  const m = 8;
  // items in the collapsed sidebar get their tooltip beside them, so it never covers the next icon
  const beside = !!el.closest(".sidebar.slim");
  let top = beside ? r.top + r.height / 2 - t.height / 2 : r.bottom + 6;
  if (!beside && top + t.height > window.innerHeight - m) top = r.top - t.height - 6;
  top = Math.min(top, window.innerHeight - t.height - m);
  const left = beside ? r.right + 10 : Math.min(Math.max(m, r.left + r.width / 2 - t.width / 2), window.innerWidth - t.width - m);
  tip.style.left = `${left}px`;
  tip.style.top = `${Math.max(m, top)}px`;
  tip.classList.add("on");
}

export function installTooltips() {
  document.addEventListener("mouseover", (e) => {
    const el = (e.target as Element | null)?.closest?.<HTMLElement>("[title], [data-tip]");
    if (el === current) return;
    restore();
    if (!el) return;
    const text = el.getAttribute("title") ?? el.dataset.tip;
    if (!text) return;
    el.dataset.tip = text;
    el.removeAttribute("title");
    current = el;
    timer = window.setTimeout(() => show(el), DELAY);
  }, true);
  document.addEventListener("mousedown", restore, true);
  document.addEventListener("scroll", restore, true);
  window.addEventListener("blur", restore);
}
