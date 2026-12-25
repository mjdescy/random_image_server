(() => {
  "use strict";

  const order = Array.isArray(window.__IMAGE_ORDER__) ? window.__IMAGE_ORDER__ : [];
  const img = document.getElementById("image");
  const stage = document.getElementById("stage");
  const prevButton = document.getElementById("prev");
  const nextButton = document.getElementById("next");

  if (!img || !stage || order.length === 0) {
    return;
  }

  let index = 0;
  const preloaded = new Map();

  function urlFor(i) {
    return "/img/" + order[i];
  }

  function preload(i) {
    if (order.length === 0) return;
    const wrapped = ((i % order.length) + order.length) % order.length;
    const id = order[wrapped];
    if (preloaded.has(id)) return;
    const image = new Image();
    image.decoding = "async";
    image.src = urlFor(wrapped);
    preloaded.set(id, image);
    // Keep only a small window of preloaded images in memory.
    if (preloaded.size > 4) {
      const currentId = order[index];
      const nextId = order[(index + 1) % order.length];
      const prevId = order[(index - 1 + order.length) % order.length];
      for (const key of preloaded.keys()) {
        if (key !== currentId && key !== nextId && key !== prevId) {
          preloaded.delete(key);
          break;
        }
      }
    }
  }

  function show(i) {
    index = ((i % order.length) + order.length) % order.length;
    const id = order[index];
    img.src = urlFor(index);
    preload(index + 1);
    preload(index - 1);
  }

  function next() {
    show(index + 1);
  }

  function prev() {
    show(index - 1);
  }

  // The server renders the first image already; schedule preloading of its
  // neighbours right away.
  preload(1);
  preload(-1);

  // Image load failures (for example a file deleted mid-session) are skipped
  // so a single missing image does not stall the viewer.
  let errorSkips = 0;
  img.addEventListener("error", () => {
    if (order.length <= 1 || errorSkips >= order.length) return;
    errorSkips += 1;
    next();
  });
  img.addEventListener("load", () => {
    errorSkips = 0;
  });

  if (nextButton) {
    nextButton.addEventListener("click", (event) => {
      event.stopPropagation();
      next();
    });
  }
  if (prevButton) {
    prevButton.addEventListener("click", (event) => {
      event.stopPropagation();
      prev();
    });
  }

  // Keyboard controls.
  window.addEventListener("keydown", (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    switch (event.key) {
      case "ArrowRight":
      case "j":
      case "J":
      case "PageDown":
        event.preventDefault();
        next();
        break;
      case "ArrowLeft":
      case "k":
      case "K":
      case "PageUp":
        event.preventDefault();
        prev();
        break;
      default:
        break;
    }
  });

  // Pointer controls: swipe left/right to navigate, single tap/click advances.
  let pointerDown = false;
  let startX = 0;
  let startY = 0;
  let startTime = 0;
  let pointerType = "mouse";
  let moved = false;

  stage.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 && event.pointerType === "mouse") return;
    pointerDown = true;
    moved = false;
    startX = event.clientX;
    startY = event.clientY;
    startTime = performance.now();
    pointerType = event.pointerType || "mouse";
    try {
      stage.setPointerCapture(event.pointerId);
    } catch (_) {
      // Ignore if pointer capture is unavailable.
    }
  });

  stage.addEventListener("pointermove", (event) => {
    if (!pointerDown) return;
    if (Math.abs(event.clientX - startX) > 10 || Math.abs(event.clientY - startY) > 10) {
      moved = true;
    }
  });

  stage.addEventListener("pointerup", (event) => {
    if (!pointerDown) return;
    pointerDown = false;
    const dx = event.clientX - startX;
    const dy = event.clientY - startY;
    const elapsed = performance.now() - startTime;
    const absX = Math.abs(dx);
    const absY = Math.abs(dy);

    if (absX > 40 && absX > absY) {
      // Horizontal swipe: left goes forward, right goes back.
      if (dx < 0) next();
      else prev();
      return;
    }
    // A single tap (touch) or click (mouse) without drag advances.
    if (absX < 12 && absY < 12 && elapsed < 700 && !moved) {
      next();
    }
  });

  stage.addEventListener("pointercancel", () => {
    pointerDown = false;
  });

  // Transient mouse chrome: show arrows briefly after mouse movement.
  let hideTimer = 0;
  window.addEventListener("mousemove", (event) => {
    if (event.pointerType && event.pointerType !== "mouse") return;
    document.body.classList.add("ui-active");
    window.clearTimeout(hideTimer);
    hideTimer = window.setTimeout(() => {
      document.body.classList.remove("ui-active");
    }, 1200);
  });

  // Touch devices should never reveal the mouse arrows.
  window.addEventListener("touchstart", () => {
    document.body.classList.remove("ui-active");
  }, { passive: true });
})();
