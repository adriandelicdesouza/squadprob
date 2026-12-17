// Radial (pie) menu that opens at the cursor and drills into sub-rings.
export interface RItem {
  label: string;
  title?: string;
  color?: string;
  angle?: number; // degrees clockwise from up; default spreads items evenly from the top
  children?: () => RLevel; // drill into a sub-ring
  action?: () => void; // leaf: run and close
}
export interface RLevel {
  title?: string;
  items: RItem[];
  center?: RItem; // default centre button is Back (or Close at the top level)
}

let lastClose = 0;
/** True right after an outside click closed the menu, so that click doesn't open a new one. */
export function radialJustClosed() {
  return performance.now() - lastClose < 400;
}

let current: { el: HTMLElement; stack: RLevel[]; cleanup: () => void } | null = null;

export function radialOpen() {
  return !!current;
}

export function closeRadial() {
  if (!current) return;
  current.cleanup();
  current.el.remove();
  current = null;
}

export function openRadial(host: HTMLElement, x: number, y: number, root: RLevel, onClose?: () => void) {
  closeRadial();
  const el = document.createElement("div");
  el.className = "radial";
  // keep the whole ring on screen
  const R = 120;
  const hw = host.clientWidth;
  const hh = host.clientHeight;
  el.style.left = `${Math.min(hw - R, Math.max(R, x))}px`;
  el.style.top = `${Math.min(hh - R, Math.max(R, y))}px`;
  host.appendChild(el);
  const stack: RLevel[] = [root];
  const stop = (e: Event) => e.stopPropagation();
  el.addEventListener("mousedown", stop);
  el.addEventListener("mouseup", stop);
  el.addEventListener("click", stop);
  el.addEventListener("dblclick", stop);
  el.addEventListener("wheel", stop);
  el.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation();
    back();
  });
  const onDocDown = (e: MouseEvent) => {
    if (!el.contains(e.target as Node)) {
      lastClose = performance.now();
      closeRadial();
    }
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.stopPropagation();
      e.preventDefault();
      closeRadial();
    } else if (e.key === "Backspace") {
      e.preventDefault();
      e.stopPropagation();
      back();
    } else if ((e.key === "0" || e.key === "Enter") && stack[stack.length - 1].center) {
      // the centre button (e.g. "direction unknown") from the keyboard
      e.preventDefault();
      e.stopPropagation();
      pick(stack[stack.length - 1].center!);
    } else if (/^[1-9]$/.test(e.key)) {
      const it = stack[stack.length - 1].items[+e.key - 1];
      if (it) {
        e.preventDefault();
        e.stopPropagation();
        pick(it);
      }
    }
  };
  setTimeout(() => document.addEventListener("mousedown", onDocDown, true), 0);
  document.addEventListener("keydown", onKey, true);
  current = {
    el,
    stack,
    cleanup: () => {
      onClose?.();
      document.removeEventListener("mousedown", onDocDown, true);
      document.removeEventListener("keydown", onKey, true);
    },
  };

  function back() {
    if (stack.length > 1) {
      stack.pop();
      render();
    } else closeRadial();
  }
  function pick(it: RItem) {
    if (it.children) {
      stack.push(it.children());
      render();
    } else {
      closeRadial();
      it.action?.();
    }
  }
  function render() {
    const lvl = stack[stack.length - 1];
    el.innerHTML = "";
    const n = lvl.items.length;
    const r = Math.max(64, Math.min(R - 26, 26 + n * 7));
    lvl.items.forEach((it, i) => {
      const a = ((it.angle ?? (360 * i) / n) * Math.PI) / 180;
      const b = document.createElement("button");
      b.className = "ritem" + (it.children ? " more" : "");
      b.style.left = `${Math.sin(a) * r}px`;
      b.style.top = `${-Math.cos(a) * r}px`;
      if (it.color) b.style.setProperty("--c", it.color);
      b.innerHTML = `<span>${it.label}</span>${n <= 9 ? `<small>${i + 1}</small>` : ""}`;
      b.title = it.title ?? it.label;
      b.addEventListener("click", () => pick(it));
      el.appendChild(b);
    });
    const c = document.createElement("button");
    c.className = "rcenter";
    const ci = lvl.center;
    c.innerHTML = ci ? `${ci.label}<small>0</small>` : stack.length > 1 ? "←" : "✕";
    c.title = ci?.title ?? (stack.length > 1 ? "Back (right-click, Backspace)" : "Close (Esc)");
    c.addEventListener("click", () => (ci ? pick(ci) : back()));
    el.appendChild(c);
    if (lvl.title) {
      const t = document.createElement("div");
      t.className = "rtitle";
      t.textContent = lvl.title;
      el.appendChild(t);
    }
  }
  render();
}
