(function () {
  "use strict";

  var MODES = ["light", "dark", "midnight"];
  var heroShot = document.getElementById("hero-shot");
  var heroButtons = document.querySelectorAll("[data-hero-mode]");
  var siteThemeButtons = document.querySelectorAll("[data-site-theme]");

  function currentMode() {
    var explicit = document.documentElement.dataset.theme;
    if (MODES.indexOf(explicit) !== -1) return explicit;
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }

  function setHeroShot(mode) {
    var src = "assets/main-" + mode + ".png";
    heroButtons.forEach(function (btn) {
      var active = btn.getAttribute("data-hero-mode") === mode;
      btn.classList.toggle("active", active);
      btn.setAttribute("aria-pressed", active ? "true" : "false");
    });
    if (!heroShot || heroShot.getAttribute("src") === src) return;
    heroShot.classList.add("fading");
    window.setTimeout(function () {
      heroShot.src = src;
      heroShot.classList.remove("fading");
    }, 120);
  }

  function setPageShots(mode) {
    document.querySelectorAll("img[data-shot]").forEach(function (img) {
      var name = img.getAttribute("data-shot");
      if (name) {
        img.src = "assets/" + name + "-" + mode + ".png";
      }
    });
  }

  function syncSiteThemeButtons(mode) {
    siteThemeButtons.forEach(function (btn) {
      var active = btn.getAttribute("data-site-theme") === mode;
      btn.classList.toggle("active", active);
      btn.setAttribute("aria-pressed", active ? "true" : "false");
    });
  }

  function applySiteTheme(mode) {
    if (MODES.indexOf(mode) === -1) return;
    document.documentElement.dataset.theme = mode;
    try {
      localStorage.setItem("libertum-theme", mode);
    } catch (e) {}
    syncSiteThemeButtons(mode);
    setPageShots(mode);
    setHeroShot(mode);
  }

  // Initialize theme controls & screenshots on load
  var initial = currentMode();
  syncSiteThemeButtons(initial);
  setPageShots(initial);
  if (heroShot && initial !== "light") {
    heroShot.src = "assets/main-" + initial + ".png";
  }
  heroButtons.forEach(function (btn) {
    var active = btn.getAttribute("data-hero-mode") === initial;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  });

  // Topbar explicit Light / Dark / Midnight switch
  siteThemeButtons.forEach(function (btn) {
    btn.addEventListener("click", function () {
      applySiteTheme(btn.getAttribute("data-site-theme"));
    });
  });

  // Hero stage independent preview switch
  heroButtons.forEach(function (btn) {
    btn.addEventListener("click", function () {
      setHeroShot(btn.getAttribute("data-hero-mode"));
    });
  });

  // Interactive workspace tour tabs with keyboard navigation
  var tourTabs = Array.prototype.slice.call(document.querySelectorAll("[data-tour-tab]"));
  var tourPanels = Array.prototype.slice.call(document.querySelectorAll(".tour-panel"));

  function activateTourTab(tab, focusTab) {
    var targetId = tab.getAttribute("aria-controls");
    tourTabs.forEach(function (t) {
      var selected = t === tab;
      t.setAttribute("aria-selected", selected ? "true" : "false");
      t.setAttribute("tabindex", selected ? "0" : "-1");
    });
    tourPanels.forEach(function (panel) {
      var match = panel.id === targetId;
      panel.hidden = !match;
      panel.classList.toggle("active", match);
    });
    if (focusTab) tab.focus();
  }

  tourTabs.forEach(function (tab, index) {
    tab.addEventListener("click", function () {
      activateTourTab(tab, false);
    });
    tab.addEventListener("keydown", function (e) {
      var nextIndex = -1;
      if (e.key === "ArrowDown" || e.key === "ArrowRight") {
        nextIndex = (index + 1) % tourTabs.length;
      } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
        nextIndex = (index - 1 + tourTabs.length) % tourTabs.length;
      } else if (e.key === "Home") {
        nextIndex = 0;
      } else if (e.key === "End") {
        nextIndex = tourTabs.length - 1;
      }
      if (nextIndex !== -1) {
        e.preventDefault();
        activateTourTab(tourTabs[nextIndex], true);
      }
    });
  });

  // Dark vs Midnight comparison slider
  var compareEl = document.getElementById("compare");
  var compareRange = document.getElementById("compare-range");

  function setCompareSplit(value) {
    if (!compareEl || !compareRange) return;
    var clamped = Math.max(0, Math.min(100, Number(value)));
    compareEl.style.setProperty("--split", clamped + "%");
    compareRange.value = String(clamped);
  }

  if (compareRange) {
    compareRange.addEventListener("input", function () {
      setCompareSplit(compareRange.value);
    });
  }

  document.querySelectorAll("[data-compare-set]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      setCompareSplit(btn.getAttribute("data-compare-set"));
    });
  });

  // Accessible screenshot lightbox
  var lightbox = document.getElementById("lightbox");
  var lightboxImg = document.getElementById("lightbox-img");
  var lightboxClose = document.getElementById("lightbox-close");
  var lastTrigger = null;

  function openLightbox(trigger) {
    var img = trigger.querySelector("img");
    if (!img || !lightbox || !lightboxImg) return;
    lastTrigger = trigger;
    lightboxImg.src = img.currentSrc || img.src;
    lightboxImg.alt = img.alt;
    lightbox.classList.add("open");
    lightbox.setAttribute("aria-hidden", "false");
    if (lightboxClose) lightboxClose.focus();
  }

  function closeLightbox() {
    if (!lightbox) return;
    lightbox.classList.remove("open");
    lightbox.setAttribute("aria-hidden", "true");
    if (lastTrigger) {
      lastTrigger.focus();
      lastTrigger = null;
    }
  }

  document.querySelectorAll("[data-zoom]").forEach(function (frame) {
    frame.addEventListener("click", function () {
      openLightbox(frame);
    });
  });

  if (lightbox) {
    lightbox.addEventListener("click", function (e) {
      if (e.target === lightbox) closeLightbox();
    });
  }

  if (lightboxClose) {
    lightboxClose.addEventListener("click", closeLightbox);
  }

  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape" && lightbox && lightbox.classList.contains("open")) {
      closeLightbox();
    }
  });

  // Subtle highlight on visitor's OS download card
  try {
    var ua = (navigator.userAgent || "").toLowerCase();
    var detected = "";
    if (ua.indexOf("win") !== -1) detected = "windows";
    else if (ua.indexOf("mac") !== -1) detected = "macos";
    else if (ua.indexOf("linux") !== -1) detected = "linux";
    if (detected) {
      var osCard = document.querySelector('.platform[data-os="' + detected + '"]');
      if (osCard) osCard.classList.add("is-current-os");
    }
  } catch (e) {}

  // Make multi-package download cards clickable anywhere on the card
  document.querySelectorAll(".platform-clickable").forEach(function (card) {
    card.addEventListener("click", function (e) {
      if (e.target.closest("a")) return;
      var primary = card.querySelector(".pkg-btn.primary");
      if (primary && primary.href) {
        window.location.href = primary.href;
      }
    });
  });

  // Keep direct download links synced to the latest GitHub release assets
  fetch("https://api.github.com/repos/wyn-cmd/libertum/releases/latest")
    .then(function (res) {
      return res.ok ? res.json() : null;
    })
    .then(function (rel) {
      if (!rel || !Array.isArray(rel.assets) || rel.assets.length === 0) return;
      var ver = (rel.tag_name || "").replace(/^v/, "");
      if (ver) {
        document.querySelectorAll("[data-release-version]").forEach(function (el) {
          el.textContent = ver;
        });
      }
      document.querySelectorAll("[data-asset-match]").forEach(function (link) {
        var suffix = link.getAttribute("data-asset-match");
        var found = rel.assets.find(function (a) {
          return a.name && a.name.endsWith(suffix);
        });
        if (found && found.browser_download_url) {
          link.href = found.browser_download_url;
        }
      });
    })
    .catch(function () {});
})();
