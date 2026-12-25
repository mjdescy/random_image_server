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

  // Zoom/pan state. The image is transformed around the viewport centre:
  // screen = centre + translate + scale * (content relative to centre).
  const MIN_SCALE = 1;
  const MAX_SCALE = 8;
  let scale = 1;
  let tx = 0;
  let ty = 0;

  function clampScale(value) {
    return Math.min(MAX_SCALE, Math.max(MIN_SCALE, value));
  }

  function clampPan() {
    if (scale <= 1.0001) {
      tx = 0;
      ty = 0;
      return;
    }
    // Keep at least part of the image on screen while zoomed.
    const maxX = (window.innerWidth * (scale - 1)) / 2 + window.innerWidth * 0.15;
    const maxY = (window.innerHeight * (scale - 1)) / 2 + window.innerHeight * 0.15;
    tx = Math.max(-maxX, Math.min(maxX, tx));
    ty = Math.max(-maxY, Math.min(maxY, ty));
  }

  function applyTransform(animate) {
    img.style.transition = animate ? "" : "none";
    if (scale <= 1.0001) {
      scale = 1;
      tx = 0;
      ty = 0;
      img.style.transform = "";
    } else {
      img.style.transform = "translate3d(" + tx + "px, " + ty + "px, 0) scale(" + scale + ")";
    }
  }

  function resetZoom(animate) {
    scale = 1;
    tx = 0;
    ty = 0;
    applyTransform(animate);
  }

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
    resetZoom(false);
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
      case "Escape":
        if (scale > 1.0001) {
          event.preventDefault();
          resetZoom(true);
        }
        break;
      default:
        break;
    }
  });

  // Safari on iOS fires proprietary gesture events for pinch gestures. Stop
  // them from zooming the page so the image viewer handles pinch itself.
  for (const type of ["gesturestart", "gesturechange", "gestureend"]) {
    document.addEventListener(
      type,
      (event) => {
        event.preventDefault();
      },
      { passive: false }
    );
  }

  // Touch controls: two-finger pinch to zoom, one-finger pan while zoomed,
  // swipe left/right to navigate, and single tap to advance (or to reset zoom).
  let pinch = null;
  let singleTouch = null;
  let mouseDown = null;

  function touchDistance(a, b) {
    return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) || 1;
  }

  stage.addEventListener(
    "touchstart",
    (event) => {
      if (event.touches.length >= 2) {
        event.preventDefault();
        const a = event.touches[0];
        const b = event.touches[1];
        pinch = {
          startDist: touchDistance(a, b),
          startScale: scale,
          startTx: tx,
          startTy: ty,
          startMidX: (a.clientX + b.clientX) / 2,
          startMidY: (a.clientY + b.clientY) / 2,
        };
        singleTouch = null;
        img.style.transition = "none";
      } else if (event.touches.length === 1 && !pinch) {
        const touch = event.touches[0];
        singleTouch = {
          startX: touch.clientX,
          startY: touch.clientY,
          lastX: touch.clientX,
          lastY: touch.clientY,
          startTime: performance.now(),
          moved: false,
          panning: scale > 1.0001,
        };
      }
      document.body.classList.remove("ui-active");
    },
    { passive: false }
  );

  stage.addEventListener(
    "touchmove",
    (event) => {
      if (pinch && event.touches.length >= 2) {
        event.preventDefault();
        const a = event.touches[0];
        const b = event.touches[1];
        const midX = (a.clientX + b.clientX) / 2;
        const midY = (a.clientY + b.clientY) / 2;
        const newScale = clampScale(pinch.startScale * (touchDistance(a, b) / pinch.startDist));
        const cx = window.innerWidth / 2;
        const cy = window.innerHeight / 2;
        // Content point that was under the initial pinch midpoint.
        const contentX = (pinch.startMidX - cx - pinch.startTx) / pinch.startScale;
        const contentY = (pinch.startMidY - cy - pinch.startTy) / pinch.startScale;
        if (newScale <= 1.0001) {
          scale = 1;
          tx = 0;
          ty = 0;
        } else {
          scale = newScale;
          tx = midX - cx - contentX * scale;
          ty = midY - cy - contentY * scale;
          clampPan();
        }
        applyTransform(false);
        return;
      }

      if (singleTouch && event.touches.length === 1) {
        event.preventDefault();
        const touch = event.touches[0];
        const dx = touch.clientX - singleTouch.lastX;
        const dy = touch.clientY - singleTouch.lastY;
        if (
          Math.abs(touch.clientX - singleTouch.startX) > 10 ||
          Math.abs(touch.clientY - singleTouch.startY) > 10
        ) {
          singleTouch.moved = true;
        }
        if (singleTouch.panning || scale > 1.0001) {
          singleTouch.panning = true;
          tx += dx;
          ty += dy;
          clampPan();
          applyTransform(false);
        }
        singleTouch.lastX = touch.clientX;
        singleTouch.lastY = touch.clientY;
      } else if (event.touches.length >= 2) {
        event.preventDefault();
      }
    },
    { passive: false }
  );

  stage.addEventListener(
    "touchend",
    (event) => {
      if (pinch) {
        if (event.touches.length < 2) {
          pinch = null;
          if (scale <= 1.0001) {
            resetZoom(true);
          } else {
            applyTransform(true);
          }
          if (event.touches.length === 1) {
            const touch = event.touches[0];
            singleTouch = {
              startX: touch.clientX,
              startY: touch.clientY,
              lastX: touch.clientX,
              lastY: touch.clientY,
              startTime: performance.now(),
              moved: true,
              panning: scale > 1.0001,
            };
          } else {
            singleTouch = null;
          }
        }
        return;
      }

      if (event.touches.length === 0 && singleTouch) {
        const tracked = singleTouch;
        singleTouch = null;
        const touch = event.changedTouches[0];
        if (!touch) return;
        const dx = touch.clientX - tracked.startX;
        const dy = touch.clientY - tracked.startY;
        const elapsed = performance.now() - tracked.startTime;
        const absX = Math.abs(dx);
        const absY = Math.abs(dy);

        if (tracked.panning || scale > 1.0001) {
          // A tap while zoomed resets the zoom instead of navigating.
          if (!tracked.moved && absX < 12 && absY < 12 && elapsed < 700) {
            resetZoom(true);
          }
          return;
        }
        if (absX > 40 && absX > absY) {
          // Horizontal swipe: left goes forward, right goes back.
          if (dx < 0) next();
          else prev();
          return;
        }
        // A single tap advances to the next image.
        if (absX < 12 && absY < 12 && elapsed < 700 && !tracked.moved) {
          next();
        }
      }
    },
    { passive: false }
  );

  stage.addEventListener(
    "touchcancel",
    () => {
      pinch = null;
      singleTouch = null;
      if (scale <= 1.0001) {
        resetZoom(true);
      } else {
        applyTransform(true);
      }
    },
    { passive: false }
  );

  // Mouse controls: click (without drag) advances, or resets zoom if zoomed.
  stage.addEventListener("pointerdown", (event) => {
    if (event.pointerType !== "mouse" || event.button !== 0) return;
    mouseDown = { x: event.clientX, y: event.clientY, time: performance.now() };
  });

  stage.addEventListener("pointerup", (event) => {
    if (event.pointerType !== "mouse" || !mouseDown) return;
    const dx = event.clientX - mouseDown.x;
    const dy = event.clientY - mouseDown.y;
    const elapsed = performance.now() - mouseDown.time;
    mouseDown = null;
    if (Math.abs(dx) < 12 && Math.abs(dy) < 12 && elapsed < 700) {
      if (scale > 1.0001) resetZoom(true);
      else next();
    }
  });

  stage.addEventListener("pointercancel", () => {
    mouseDown = null;
  });

  window.addEventListener("resize", () => {
    if (scale > 1.0001) {
      clampPan();
      applyTransform(false);
    }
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
  window.addEventListener(
    "touchstart",
    () => {
      document.body.classList.remove("ui-active");
    },
    { passive: true }
  );
})();
