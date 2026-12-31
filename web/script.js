(function () {
  "use strict";
  var FREQS = [587.3, 523.3, 440, 392, 329.6, 293.7, 220, 146.8];
  var restrung = false;
  var audio = null;

  var switches = Array.prototype.slice.call(
    document.querySelectorAll("[data-strings-state]"),
  );
  var strings = Array.prototype.slice.call(
    document.querySelectorAll("[data-string]"),
  );
  var column = document.querySelector(".strings-col");
  var labels = strings.map(function (button) {
    var hz = button.querySelector(".hz");
    return hz ? hz.textContent.trim() : "";
  });

  function setStrings(on) {
    if (column) {
      column.classList.toggle("is-restrung", on);
    }
    strings.forEach(function (button, index) {
      var broken = index < 3 && !on;
      button.setAttribute(
        "aria-label",
        (broken ? "Broken string, " : "Pluck the string at ") + labels[index],
      );
    });
  }

  function setSwitches(on) {
    switches.forEach(function (button) {
      var isOnButton = button.getAttribute("data-strings-state") === "on";
      button.setAttribute("aria-pressed", String(isOnButton === on));
    });
  }

  function pluck(index) {
    if (index < 3 && !restrung) {
      return;
    }
    var line = strings[index].querySelector(".string-line");
    if (
      line &&
      !window.matchMedia("(prefers-reduced-motion: reduce)").matches &&
      line.animate
    ) {
      line.animate(
        [0, 7, -6, 5, -4, 3, -2, 1, 0].map(function (y) {
          return { transform: "translateY(" + y + "px)" };
        }),
        { duration: 620, easing: "ease-out" },
      );
    }
    var AC = window.AudioContext || window.webkitAudioContext;
    if (!AC) {
      return;
    }
    if (!audio) {
      audio = new AC();
    }
    if (audio.state === "suspended") {
      audio.resume();
    }
    var freq = FREQS[index];
    var t = audio.currentTime;
    var gain = audio.createGain();
    gain.connect(audio.destination);
    gain.gain.setValueAtTime(0.0001, t);
    gain.gain.exponentialRampToValueAtTime(0.16, t + 0.008);
    gain.gain.exponentialRampToValueAtTime(0.0001, t + 1.5);
    [
      [1, "triangle", 0],
      [2, "sine", 3],
    ].forEach(function (pair) {
      var osc = audio.createOscillator();
      osc.type = pair[1];
      osc.frequency.value = freq * pair[0];
      osc.detune.value = pair[2];
      osc.connect(gain);
      osc.start(t);
      osc.stop(t + 1.6);
    });
  }

  switches.forEach(function (button) {
    button.addEventListener("click", function () {
      restrung = button.getAttribute("data-strings-state") === "on";
      setSwitches(restrung);
      setStrings(restrung);
    });
  });

  strings.forEach(function (button, index) {
    button.addEventListener("click", function () {
      pluck(index);
    });
  });
})();
