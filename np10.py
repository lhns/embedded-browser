def edit(p, pairs):
    s=open(p,newline='',encoding='utf-8').read()
    for a,b in pairs:
        assert a in s,(p,a)
        s=s.replace(a,b,1)
    open(p,'w',newline='',encoding='utf-8').write(s)
edit('src/intl/date.rs',[
('''        date_pat = (f.any_date() || f.era.is_some())
            .then(|| expand_date(data::DATE_PATTERNS[loc.index()][date_key(f)], f));''','''        // An era with time fields only is the era, then the time (`AD, 12 AM`).
        date_pat = if f.any_date() {
            Some(expand_date(data::DATE_PATTERNS[loc.index()][date_key(f)], f))
        } else {
            f.era.map(|_| expand_date("G", f))
        };'''),
('''        } else if (loc == DataLocale::En || f.minute.is_some())
            && f.weekday.is_some()''','''        } else if (loc == DataLocale::En || f.minute.is_some())
            && f.weekday.is_some()
            && f.tz.is_none()'''),
('''        let unpadded = en_gb
            && ((hc == HourCycle::H24 && f.minute.is_some())''','''        // A requested 2-digit minute makes en-GB's hour numeric (`0:05`), a numeric one not.
        let unpadded = en_gb
            && ((hc == HourCycle::H24 && f.minute.is_some())
                || (!style && w == W::Numeric && f.minute == Some(W::TwoDigit))'''),
])
