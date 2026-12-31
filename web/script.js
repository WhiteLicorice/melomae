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
    try {
      if (!audio) {
        audio = new AC();
      }
    } catch (err) {
      return;
    }
    if (audio.state === "suspended") {
      var resumed = audio.resume();
      if (resumed && resumed.catch) {
        resumed.catch(function () {});
      }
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

// The hear section. Its AudioContext stays its own, apart from the strings above.
(function () {
  "use strict";
  var SONGS = [
    {
      slug: "tellmyma",
      title: "Tell My Ma",
      artist: "Hanging Stones",
      deed: "https://creativecommons.org/licenses/by-sa/3.0/",
      deedLabel: "CC BY-SA 3.0",
      source: "https://archive.org/details/HangingStonesDemoCuts",
    },
    {
      slug: "karjala",
      title: "Karjala",
      artist: "Valkyrend Variete",
      deed: "https://creativecommons.org/licenses/by-sa/3.0/",
      deedLabel: "CC BY-SA 3.0",
      source: "https://archive.org/details/Karjala",
    },
    {
      slug: "barthelasse",
      title: "La Barthelasse",
      artist: "Stefano Baldan",
      deed: "https://creativecommons.org/licenses/by/4.0/",
      deedLabel: "CC BY 4.0",
      source: "https://archive.org/details/stefano-baldan-lalba",
    },
    {
      slug: "willow",
      title: "The Willow Tree",
      artist: "Fern Vale",
      deed: "https://creativecommons.org/licenses/by-sa/4.0/",
      deedLabel: "CC BY-SA 4.0",
      source: "https://archive.org/details/fern-vale-the-willow-tree-english",
    },
  ];
  var VERSIONS = ["mp3", "melomae"];

  var pickers = Array.prototype.slice.call(document.querySelectorAll(".song-btn"));
  var versionButtons = Array.prototype.slice.call(
    document.querySelectorAll("[data-hear-state]"),
  );
  var playButton = document.getElementById("hear-play");
  var note = document.getElementById("hear-note");
  var credit = document.getElementById("hear-credit");
  var pic = document.getElementById("hear-pic");
  var head = document.getElementById("hear-head");
  var images = {
    mp3: document.getElementById("hear-img-mp3"),
    melomae: document.getElementById("hear-img-melomae"),
  };
  if (!pic || !playButton) {
    return;
  }

  var song = 0;
  var version = "mp3";
  var ctx = null;
  var set = null;
  var gains = {};
  var playing = false;
  var loading = false;
  var t0 = 0;
  var pos = 0;
  var token = 0;
  var cache = {};

  function clipUrl(slug, ver) {
    return "audio/" + slug + "-" + ver + ".m4a";
  }
  function picUrl(slug, ver) {
    return "audio/" + slug + "-" + ver + ".jpg";
  }
  function length() {
    var hit = cache[song];
    return hit ? hit.mp3.duration : 25;
  }
  function now() {
    if (!playing) {
      return pos;
    }
    var span = length();
    return span > 0 ? (ctx.currentTime - t0) % span : 0;
  }

  function drawHead() {
    var span = length();
    var at = now();
    head.style.left = span > 0 ? (at / span) * 100 + "%" : "0%";
    var whole = Math.round(at);
    var total = Math.round(span);
    pic.setAttribute("aria-valuemax", String(total));
    pic.setAttribute("aria-valuenow", String(whole));
    pic.setAttribute("aria-valuetext", whole + " of " + total + " seconds");
  }

  function draw() {
    pickers.forEach(function (button, index) {
      button.setAttribute("aria-pressed", String(index === song));
    });
    versionButtons.forEach(function (button) {
      button.setAttribute(
        "aria-pressed",
        String(button.getAttribute("data-hear-state") === version),
      );
    });
    var item = SONGS[song];
    VERSIONS.forEach(function (ver) {
      var url = picUrl(item.slug, ver);
      if (!images[ver].src.endsWith(url)) {
        images[ver].src = url;
      }
      images[ver].classList.toggle("is-on", ver === version);
    });
    credit.innerHTML =
      "“" +
      item.title +
      "” by " +
      item.artist +
      ' · <a href="' +
      item.deed +
      '">' +
      item.deedLabel +
      '</a> · <a href="' +
      item.source +
      '">archive.org</a> · <a href="audio/LICENSES.md">Excerpt, changed</a>';
    if (!loading) {
      playButton.textContent = playing ? "Pause" : "Play";
    }
    drawHead();
  }

  function makeSet(buffers) {
    var t = ctx.currentTime + 0.05;
    var at = pos % length();
    var out = { sources: [], gains: {} };
    VERSIONS.forEach(function (ver) {
      var src = ctx.createBufferSource();
      src.buffer = buffers[ver];
      src.loop = true;
      var gain = ctx.createGain();
      gain.gain.value = ver === version ? 1 : 0;
      src.connect(gain).connect(ctx.destination);
      src.start(t, at);
      out.sources.push(src);
      out.gains[ver] = gain;
    });
    gains = out.gains;
    t0 = t - at;
    return out;
  }

  function stopSet() {
    if (!set) {
      return;
    }
    var t = ctx.currentTime;
    VERSIONS.forEach(function (ver) {
      gains[ver].gain.setTargetAtTime(0, t, 0.006);
    });
    var old = set;
    setTimeout(function () {
      old.sources.forEach(function (src) {
        try {
          src.stop();
        } catch (err) {}
      });
    }, 60);
    set = null;
    gains = {};
  }

  function start(at) {
    token += 1;
    var mine = token;
    pos = at;
    if (!ctx) {
      var AC = window.AudioContext || window.webkitAudioContext;
      if (!AC) {
        note.textContent = "The song did not load. Press Play to try again.";
        return;
      }
      try {
        ctx = new AC();
      } catch (err) {
        note.textContent = "The song did not load. Press Play to try again.";
        return;
      }
    }
    if (ctx.state === "suspended") {
      var resumed = ctx.resume();
      if (resumed && resumed.catch) {
        resumed.catch(function () {});
      }
    }
    loading = true;
    playButton.disabled = true;
    playButton.textContent = "Loading";
    note.textContent = "";
    var begin = function (buffers) {
      if (mine !== token) {
        return;
      }
      loading = false;
      playButton.disabled = false;
      stopSet();
      set = makeSet(buffers);
      playing = true;
      draw();
    };
    if (cache[song]) {
      begin(cache[song]);
      return;
    }
    var item = SONGS[song];
    Promise.all(
      VERSIONS.map(function (ver) {
        return fetch(clipUrl(item.slug, ver))
          .then(function (res) {
            if (!res.ok) {
              throw new Error("clip " + res.status);
            }
            return res.arrayBuffer();
          })
          .then(function (data) {
            return ctx.decodeAudioData(data);
          });
      }),
    )
      .then(function (decoded) {
        var buffers = { mp3: decoded[0], melomae: decoded[1] };
        if (mine === token) {
          cache[song] = buffers;
        }
        begin(buffers);
      })
      .catch(function () {
        if (mine !== token) {
          return;
        }
        loading = false;
        playButton.disabled = false;
        playing = false;
        playButton.textContent = "Play";
        note.textContent = "The song did not load. Press Play to try again.";
        drawHead();
      });
  }

  function pause() {
    token += 1;
    pos = now();
    playing = false;
    if (ctx) {
      stopSet();
    }
    draw();
  }

  function seek(at) {
    pos = Math.max(0, Math.min(length(), at));
    if (playing) {
      start(pos);
    } else {
      draw();
    }
  }

  playButton.addEventListener("click", function () {
    if (loading) {
      return;
    }
    if (playing) {
      pause();
    } else {
      start(pos);
    }
  });

  pickers.forEach(function (button, index) {
    button.addEventListener("click", function () {
      song = index;
      pos = 0;
      playing = false;
      draw();
      start(0);
    });
  });

  versionButtons.forEach(function (button) {
    button.addEventListener("click", function () {
      version = button.getAttribute("data-hear-state");
      if (set) {
        var t = ctx.currentTime;
        VERSIONS.forEach(function (ver) {
          gains[ver].gain.setTargetAtTime(ver === version ? 1 : 0, t, 0.006);
        });
      }
      draw();
    });
  });

  pic.addEventListener("pointerdown", function (event) {
    var rect = pic.getBoundingClientRect();
    if (rect.width <= 0) {
      return;
    }
    seek(((event.clientX - rect.left) / rect.width) * length());
  });

  pic.addEventListener("keydown", function (event) {
    var step = event.shiftKey ? 10 : 2;
    if (event.key === "ArrowRight") {
      seek(now() + step);
    } else if (event.key === "ArrowLeft") {
      seek(now() - step);
    } else if (event.key === "Home") {
      seek(0);
    } else if (event.key === "End") {
      seek(length());
    } else {
      return;
    }
    event.preventDefault();
  });

  // The moving line carries the position, so it runs even under reduced motion.
  (function tick() {
    if (playing) {
      drawHead();
    }
    requestAnimationFrame(tick);
  })();

  draw();
})();
