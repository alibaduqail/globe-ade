// The page that holds an MCP app on the phone. Globe's page is the outer one.
// The app runs inside it, in an opaque sandboxed frame without any network.

export const MAX_MESSAGE = 256 * 1024;
/** More messages than this in a second stop the app. */
export const MAX_RATE = 200;

// The app's page inherits this policy from the outer page and can only narrow
// it. `frame-src 'none'` also stops the app from leaving for another address.
const POLICY = [
  "default-src 'none'",
  "script-src 'unsafe-inline'",
  "style-src 'unsafe-inline'",
  'img-src data: blob:',
  'font-src data:',
  'media-src data: blob:',
  "connect-src 'none'",
  "frame-src 'none'",
  "worker-src 'none'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
  "webrtc 'block'",
].join('; ');

const META = `<meta http-equiv="Content-Security-Policy" content="${POLICY}">`;

// Connections that older engines make outside the policy, and the handles to
// React Native, which both systems also give to inner frames.
const REMOVE = `["RTCPeerConnection","webkitRTCPeerConnection","RTCDataChannel","WebTransport","ReactNativeWebView","webkit"]
.forEach(function(name){try{Object.defineProperty(window,name,{value:undefined,writable:false,configurable:false})}catch(error){}});`;

/** iOS runs this in every frame before its page. Android runs it only in the outer one, where it does nothing. */
export const INNER_FRAMES = `if(window!==window.top){${REMOVE}}true;`;

const literal = (value: string) => JSON.stringify(value).replace(/</g, '\\u003c');

/**
 * The outer page. Only it knows `secret`, so a message that the app hands to
 * React Native on its own is never taken for one that was checked here.
 */
export function appDocument(html: string, secret: string): string {
  return `<!doctype html><html><head><meta charset="utf-8">${META}
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>html,body{margin:0;height:100%;background:transparent}iframe{border:0;display:block;width:100%;height:100%}</style>
</head><body><script>(function(){
var secret=${literal(secret)},frame=document.createElement("iframe"),live=true,loads=0,count=0,since=0;
function send(text){window.ReactNativeWebView.postMessage(text);}
function stop(reason){
  if(!live)return;
  live=false;
  frame.remove();
  send(JSON.stringify({secret:secret,stopped:reason}));
}
frame.addEventListener("load",function(){if(++loads>1)stop("left");});
window.addEventListener("message",function(event){
  if(!live||!frame.contentWindow||event.source!==frame.contentWindow||event.origin!=="null")return;
  var now=Date.now(),text;
  if(now-since>=1000){since=now;count=0;}
  if(++count>${MAX_RATE})return stop("flood");
  try{text=JSON.stringify({secret:secret,message:event.data});}catch(error){return;}
  if(text.length<=${MAX_MESSAGE})send(text);
});
window.globeReceive=function(text){
  if(live&&frame.contentWindow)frame.contentWindow.postMessage(JSON.parse(text),"*");
};
frame.setAttribute("sandbox","allow-scripts");
frame.setAttribute("allow","");
frame.setAttribute("referrerpolicy","no-referrer");
frame.setAttribute("title","MCP app");
frame.srcdoc=${literal(`${META}<script>${REMOVE}</script>${html}`)};
document.body.appendChild(frame);
})();</script></body></html>`;
}

/** Hands one message to the app. Text inside text, so that no key in it is read as code. */
export const delivery = (message: unknown) =>
  `window.globeReceive&&window.globeReceive(${JSON.stringify(JSON.stringify(message))});true;`;

/** The two addresses of the page itself. Any other is refused, never passed to a browser. */
export const mayLoad = (url: string) => url === 'about:blank' || url === 'about:srcdoc';
