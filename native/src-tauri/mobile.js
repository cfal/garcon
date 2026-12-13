(() => {
  if (window.top !== window || !/^https?:$/.test(location.protocol)) return;
  Object.defineProperty(window, '__GARCON_NATIVE__', {
    value: Object.freeze({
      version: 1,
      requestServerChooser: () => location.assign('garcon-host://switch-server/'),
      lifecycle: Object.freeze({
        requestReload: () => location.assign('garcon-host://reload-server/'),
        reportReady: () => location.assign('garcon-host://page-ready/'),
      }),
    }),
  });
})();
