/* Language suggestion. The English pages carry two hidden banners, one per Chinese language, written in that
   language. When the first language of the browser is Chinese and the visitor has not chosen a language, the
   matching banner is shown; closing it or choosing a language is remembered in localStorage (no cookie), which
   default-lang.js reads on the English home page. This script redirects nothing. */
(function () {
  var KEY = 'kunlun-lang';
  var switchLinks = document.querySelectorAll('.lang-switch a[data-lang-code]');

  switchLinks.forEach(function (link) {
    link.addEventListener('click', function () {
      try { localStorage.setItem(KEY, link.getAttribute('data-lang-code')); } catch (e) { /* not remembered */ }
    });
  });

  var banners = document.querySelectorAll('[data-suggest]');
  if (!banners.length) return;
  var stored = null;
  try { stored = localStorage.getItem(KEY); } catch (e) { stored = null; }
  if (stored) return;

  var languages = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ''];
  var first = String(languages[0] || '').toLowerCase();
  if (first.indexOf('zh') !== 0) return;
  var target = /^zh-(tw|hk|mo)(-|$)|hant/.test(first) ? 'zh-tw' : 'zh-cn';

  banners.forEach(function (banner) {
    if (banner.getAttribute('data-suggest') !== target) return;
    var go = banner.querySelector('[data-suggest-go]');
    var same = document.querySelector('.lang-switch a[data-lang-code="' + target + '"]');
    if (go && same) go.setAttribute('href', same.getAttribute('href'));
    if (go) {
      go.addEventListener('click', function () {
        try { localStorage.setItem(KEY, target); } catch (e) { /* not remembered */ }
      });
    }
    banner.querySelectorAll('[data-suggest-stay]').forEach(function (button) {
      button.addEventListener('click', function () {
        banner.hidden = true;
        try { localStorage.setItem(KEY, 'stay'); } catch (e) { /* not remembered */ }
      });
    });
    banner.hidden = false;
  });
})();
