p='src/host/tests/intl.rs'
s=open(p,newline='',encoding='utf-8').read()
a=s.index("            (\n                \"new Intl.DateTimeFormat('en', {hour: '2-digit', minute: '2-digit', timeZone: 'UTC'}).formatRange(0, 600000)\"")
b=s.index("            (\n                \"new Intl.DateTimeFormat('en', {era")
T='\u{2009}\u{2013}\u{2009}'
cases=[("{hour: '2-digit', minute: '2-digit'}","0, 600000","12:00"+T+"12:10 AM"),
("{hour: '2-digit', minute: '2-digit'}","0, 7200000","12:00"+T+"2:00 AM"),
("{hour: '2-digit'}","0, 7200000","12"+T+"2 AM"),
("{hour: '2-digit', minute: '2-digit'}","7200000, 18000000","2:00"+T+"5:00 AM"),
("{hour: '2-digit', minute: '2-digit'}","46800000, 54000000","1:00"+T+"3:00 PM"),
("{hour: '2-digit', minute: '2-digit', second: '2-digit'}","7200000, 18000000","2:00:00 AM"+T+"5:00:00 AM"),
("{hour: '2-digit', minute: '2-digit', hour12: false}","0, 600000","00:00"+T+"00:10"),
("{year: '2-digit', month: '2-digit', day: '2-digit'}","0, 259200000","1/1/70"+T+"1/4/70"),
]
out=''
for o,r,w in cases:
    out+='            (\n                "new Intl.DateTimeFormat(\'en\', %s.constructor === 0 ? 0 : Object.assign({timeZone: \'UTC\'}, %s)).formatRange(%s)",\n                "%s",\n            ),\n' % (o,o,r,w)
s=s[:a]+out+s[b:]
open(p,'w',newline='',encoding='utf-8').write(s)
