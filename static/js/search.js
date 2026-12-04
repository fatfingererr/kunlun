/* Search box over the Pagefind index that `pagefind --site <output>` writes to /pagefind/. The box stays hidden
   when the index is missing. The index and its WebAssembly run from this site; nothing is requested elsewhere. */
(function () {
  var box = document.querySelector('[data-search]');
  if (!box) return;
  var base = document.body.getAttribute('data-base');
  var input = box.querySelector('.search-input');
  var list = box.querySelector('.search-results');
  var empty = input.getAttribute('data-empty') || '';
  var pagefind = null;
  var counter = 0;

  fetch(base + '/pagefind/pagefind-entry.json').then(function (response) {
    if (response.ok) box.hidden = false;
  }).catch(function () { /* no index: the box stays hidden */ });

  function load() {
    if (!pagefind) {
      pagefind = import(base + '/pagefind/pagefind.js').then(function (module) {
        return module;
      });
    }
    return pagefind;
  }

  function show(items) {
    list.textContent = '';
    if (!items.length) {
      var none = document.createElement('li');
      none.textContent = empty;
      list.appendChild(none);
    }
    items.forEach(function (data) {
      var li = document.createElement('li');
      var link = document.createElement('a');
      link.href = data.url;
      link.textContent = (data.meta && data.meta.title) || data.url;
      li.appendChild(link);
      var excerpt = document.createElement('p');
      excerpt.innerHTML = data.excerpt;
      li.appendChild(excerpt);
      list.appendChild(li);
    });
    list.hidden = false;
  }

  function run() {
    var term = input.value.trim();
    var mine = ++counter;
    if (!term) { list.hidden = true; return; }
    load().then(function (pf) {
      return pf.debouncedSearch(term, {}, 150);
    }).then(function (search) {
      if (!search || mine !== counter) return null;
      return Promise.all(search.results.slice(0, 8).map(function (result) { return result.data(); }));
    }).then(function (items) {
      if (items && mine === counter) show(items);
    }).catch(function () { list.hidden = true; });
  }

  input.addEventListener('input', run);
  input.addEventListener('focus', function () { load(); if (input.value.trim()) list.hidden = false; });
  document.addEventListener('keydown', function (event) {
    if (event.key === 'Escape') list.hidden = true;
  });
  document.addEventListener('click', function (event) {
    if (!box.contains(event.target)) list.hidden = true;
  });
})();
