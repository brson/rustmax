// Restore the sidebar's collapsed state, and toggle it with the nav button.
//
// Loaded from <head>, so the state applies before the first paint.
(function() {
    var k = 'rustdoc-nav';
    var stored = localStorage.getItem(k);
    var mobile = window.matchMedia('(max-width: 768px)');
    var collapsed = stored ? stored === 'collapsed' : mobile.matches;
    if (collapsed) document.documentElement.classList.add('nav-collapsed');
    document.addEventListener('click', function(e) {
        if (e.target.classList.contains('nav-toggle')) {
            var c = document.documentElement.classList.toggle('nav-collapsed');
            localStorage.setItem(k, c ? 'collapsed' : 'expanded');
        }
    });
})();
