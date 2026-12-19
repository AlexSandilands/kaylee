// Kaylee Finance's dashboard: the privacy switch and the tooltips. Nothing here fetches or sends anything; the
// switch's state stays in this browser's localStorage. Text goes into the page with textContent only.
(function () {
  "use strict";
  var root = document.documentElement;
  var KEY = "kaylee-finance-private";
  try {
    if (localStorage.getItem(KEY) === "1") root.classList.add("private");
  } catch (e) {
    // Storage is off: the switch still works for this page.
  }

  document.addEventListener("DOMContentLoaded", function () {
    var button = document.getElementById("privacy");
    function shown() {
      var hidden = root.classList.contains("private");
      button.setAttribute("aria-pressed", hidden ? "true" : "false");
      button.textContent = hidden ? "Show amounts" : "Hide amounts";
    }
    if (button) {
      shown();
      button.addEventListener("click", function () {
        root.classList.toggle("private");
        try {
          localStorage.setItem(KEY, root.classList.contains("private") ? "1" : "0");
        } catch (e) {}
        shown();
        hide();
      });
    }

    var tip = document.createElement("div");
    tip.className = "tip";
    tip.setAttribute("role", "tooltip");
    tip.hidden = true;
    document.body.appendChild(tip);

    function hide() {
      tip.hidden = true;
    }
    function place(x, y) {
      var box = tip.getBoundingClientRect();
      var left = Math.min(x + 14, window.innerWidth - box.width - 8);
      var top = y - box.height - 12;
      if (top < 8) top = y + 16;
      tip.style.left = Math.max(8, left) + "px";
      tip.style.top = top + "px";
    }
    // The first line, the value, leads; the rest says what it is.
    function open(target, x, y) {
      if (root.classList.contains("private")) return;
      tip.replaceChildren();
      target.getAttribute("data-tip").split("\n").forEach(function (line, index) {
        var part = document.createElement(index === 0 ? "strong" : "span");
        part.textContent = line;
        tip.appendChild(part);
      });
      tip.hidden = false;
      place(x, y);
    }
    document.querySelectorAll("[data-tip]").forEach(function (target) {
      target.addEventListener("pointermove", function (event) {
        open(target, event.clientX, event.clientY);
      });
      target.addEventListener("pointerleave", hide);
      target.addEventListener("focus", function () {
        var box = target.getBoundingClientRect();
        open(target, box.left + box.width / 2, box.top);
      });
      target.addEventListener("blur", hide);
    });
    document.addEventListener("keydown", function (event) {
      if (event.key === "Escape") hide();
    });
    window.addEventListener("scroll", hide, { passive: true });
  });
})();
