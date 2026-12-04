/* The site opens in Simplified Chinese. This script runs only on the English home page, before the page is drawn:
   a visitor goes on to the Simplified Chinese home page, or to the Traditional Chinese one when that was the last
   language chosen, unless English was chosen before (the language switcher and the suggestion banner remember the
   choice in localStorage) or the address asks for English with ?lang=en, which is remembered as well. */
(function () {
  var KEY = 'kunlun-lang';
  var script = document.currentScript;
  if (!script) return;
  var stored = null;
  try {
    if (/[?&]lang=en(&|$)/.test(location.search)) {
      localStorage.setItem(KEY, 'en');
      return;
    }
    stored = localStorage.getItem(KEY);
  } catch (e) {
    if (/[?&]lang=en(&|$)/.test(location.search)) return;
  }
  if (stored === 'en' || stored === 'stay') return;
  var target = stored === 'zh-tw' ? script.getAttribute('data-zh-tw') : script.getAttribute('data-zh-cn');
  if (target) location.replace(target);
})();
