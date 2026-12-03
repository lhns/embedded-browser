(function(){var k=globalThis.__dcKept||[],t=globalThis.__dcTouched||{},a=0,b=0;k.forEach(function(e){if(t[e[1]])a+=e[0];else b+=e[0];});
console.log('datatouch touched '+(a/1048576).toFixed(2)+' MB, untouched '+(b/1048576).toFixed(2)+' MB; '+k.map(function(e){return (t[e[1]]?'T':'-')+(e[0]/1024).toFixed(0)+'K:'+e[1].slice(-60)}).join(' | '));})();
