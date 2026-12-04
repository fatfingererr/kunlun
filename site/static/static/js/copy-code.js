/* Adds a copy button to every code block of the page content. The labels come from the data-copy and
   data-copied attributes of <body>, which the templates fill from the UI strings. */
(function () {
  var body = document.body;
  var label = body.getAttribute('data-copy') || 'Copy';
  var done = body.getAttribute('data-copied') || 'Copied';

  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) return navigator.clipboard.writeText(text);
    return new Promise(function (resolve, reject) {
      var area = document.createElement('textarea');
      area.value = text;
      area.setAttribute('readonly', '');
      area.className = 'copy-scratch';
      document.body.appendChild(area);
      area.select();
      var ok = false;
      try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
      document.body.removeChild(area);
      if (ok) resolve(); else reject(new Error('copy failed'));
    });
  }

  document.querySelectorAll('.content pre').forEach(function (pre) {
    var button = document.createElement('button');
    button.type = 'button';
    button.className = 'copy-button';
    button.textContent = label;
    button.addEventListener('click', function () {
      var code = pre.querySelector('code');
      copyText((code || pre).textContent).then(function () {
        button.textContent = done;
        setTimeout(function () { button.textContent = label; }, 1500);
      }, function () { /* the text stays selectable */ });
    });
    pre.appendChild(button);
  });
})();
