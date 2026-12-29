// The first version of this site used a service worker. Browsers that still have
// it load this file as its update, and it removes itself.
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.registration.unregister()));
