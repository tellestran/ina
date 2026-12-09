// The project's own pages.dev address serves the same site; send it to the real one.
// Preview deployments (<hash>.tkdy-ina.pages.dev) are left alone.
export const onRequest = ({ request, next }) => {
  const url = new URL(request.url);
  if (url.hostname !== "tkdy-ina.pages.dev") return next();
  url.protocol = "https:";
  url.hostname = "ina.tkdy.dev";
  return Response.redirect(url.toString(), 301);
};
