/* Recordings: a <video data-autoplay> plays silently in a loop while it is on screen, unless the visitor prefers
   reduced motion; then the poster and the controls stay and nothing moves by itself. */
(function () {
  var videos = document.querySelectorAll('video[data-autoplay]');
  if (!videos.length) return;
  if (window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  if (!('IntersectionObserver' in window)) return;

  var observer = new IntersectionObserver(function (entries) {
    entries.forEach(function (entry) {
      var video = entry.target;
      if (entry.isIntersecting) {
        var started = video.play();
        if (started && started.catch) started.catch(function () { video.controls = true; });
      } else {
        video.pause();
      }
    });
  }, { threshold: 0.4 });

  videos.forEach(function (video) {
    video.controls = false;
    video.preload = 'metadata';
    observer.observe(video);
  });
})();
