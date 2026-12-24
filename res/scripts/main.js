const root = document.documentElement;
const pauseButton = document.querySelector(".pause");
const tagline = document.querySelector(".tagline");
const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");

// Editable elements force pre-wrap in Chromium, so collapse the whitespace left by HTML formatting.
tagline.textContent = tagline.textContent.replace(/\s+/g, " ").trim();

const motionLabels = {
  idle: { label: "Pause motion", title: "Pause" },
  paused: { label: "Resume motion", title: "Resume" },
};

function applyPaused(paused) {
  root.classList.toggle("paused", paused);
  pauseButton.setAttribute("aria-pressed", String(paused));
  const words = paused ? motionLabels.paused : motionLabels.idle;
  pauseButton.setAttribute("aria-label", words.label);
  pauseButton.title = words.title;
}

function syncMotionPreference() {
  // With reduced motion the portrait never animates, so the control has nothing to toggle.
  if (motionQuery.matches) {
    pauseButton.hidden = true;
    applyPaused(false);
  } else {
    pauseButton.hidden = false;
  }
}

syncMotionPreference();
motionQuery.addEventListener("change", syncMotionPreference);

pauseButton.addEventListener("click", () => {
  applyPaused(!root.classList.contains("paused"));
});

function insertPlainText(text) {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return;
  }
  const range = selection.getRangeAt(0);
  if (!tagline.contains(range.commonAncestorContainer)) {
    return;
  }
  range.deleteContents();
  const node = document.createTextNode(text);
  range.insertNode(node);
  range.setStartAfter(node);
  range.collapse(true);
  selection.removeAllRanges();
  selection.addRange(range);
}

// plaintext-only is not honoured by every browser yet, so strip formatting ourselves.
tagline.addEventListener("paste", (event) => {
  event.preventDefault();
  const text = event.clipboardData
    ? event.clipboardData.getData("text/plain")
    : "";
  if (text) {
    insertPlainText(text.replace(/\s+/g, " "));
  }
});

tagline.addEventListener("keydown", (event) => {
  if (event.key === "Enter") {
    event.preventDefault();
    tagline.blur();
  }
});

tagline.addEventListener("blur", () => {
  tagline.textContent = tagline.textContent.replace(/\s+/g, " ").trim();
});

const download = document.querySelector(".download");
const downloadTrigger = document.querySelector(".download-trigger");
const downloadMenu = document.querySelector(".menu");
const downloadItems = Array.from(downloadMenu.querySelectorAll(".menu-item"));

function isDownloadOpen() {
  return downloadTrigger.getAttribute("aria-expanded") === "true";
}

function setDownloadOpen(open) {
  downloadTrigger.setAttribute("aria-expanded", String(open));
  downloadMenu.hidden = !open;
}

function focusDownloadItem(index) {
  const item =
    downloadItems[(index + downloadItems.length) % downloadItems.length];
  if (item) {
    item.focus();
  }
}

downloadTrigger.addEventListener("click", () => {
  const open = !isDownloadOpen();
  setDownloadOpen(open);
  if (open) {
    focusDownloadItem(0);
  }
});

downloadTrigger.addEventListener("keydown", (event) => {
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    setDownloadOpen(true);
    focusDownloadItem(event.key === "ArrowDown" ? 0 : downloadItems.length - 1);
  }
});

download.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && isDownloadOpen()) {
    event.preventDefault();
    setDownloadOpen(false);
    downloadTrigger.focus();
  }
});

downloadMenu.addEventListener("keydown", (event) => {
  const current = downloadItems.indexOf(document.activeElement);
  if (current === -1) {
    return;
  }
  if (event.key === "ArrowDown") {
    event.preventDefault();
    focusDownloadItem(current + 1);
  } else if (event.key === "ArrowUp") {
    event.preventDefault();
    focusDownloadItem(current - 1);
  } else if (event.key === "Home") {
    event.preventDefault();
    focusDownloadItem(0);
  } else if (event.key === "End") {
    event.preventDefault();
    focusDownloadItem(downloadItems.length - 1);
  }
});

download.addEventListener("focusout", (event) => {
  // relatedTarget is null when focus leaves the page, so close in that case too.
  if (isDownloadOpen() && !download.contains(event.relatedTarget)) {
    setDownloadOpen(false);
  }
});

document.addEventListener("pointerdown", (event) => {
  if (isDownloadOpen() && !download.contains(event.target)) {
    setDownloadOpen(false);
  }
});

downloadItems.forEach((item) => {
  item.addEventListener("click", () => {
    setDownloadOpen(false);
  });
});

const releaseLinks = Array.from(
  document.querySelectorAll("[data-release-asset]"),
);
const versionLabels = Array.from(document.querySelectorAll("[data-version]"));
const releaseBase =
  "https://github.com/catilgrass/rin-agent/releases/download/";

// The version file beside this page carries the current release; the href in the HTML
// is only the fallback for file:// visits, where fetch is blocked.
async function loadReleaseLinks() {
  try {
    const response = await fetch("version.txt", { cache: "no-store" });
    if (!response.ok) {
      return;
    }
    const version = (await response.text()).trim().replace(/^v/, "");
    if (!/^\d+\.\d+\.\d+$/.test(version)) {
      return;
    }
    releaseLinks.forEach((link) => {
      const asset = link.getAttribute("data-release-asset");
      if (asset) {
        link.href = `${releaseBase}v${version}/${asset}`;
      }
    });
    versionLabels.forEach((label) => {
      label.textContent = `v${version}`;
    });
  } catch {
    // fetch is blocked on file:// pages, so the fallback href stays in place.
  }
}

loadReleaseLinks();
