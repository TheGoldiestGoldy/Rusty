"""Render the published Rusty Ember/Grid launch dataset (requires Pillow)."""
import argparse, colorsys, json, re
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont, PngImagePlugin

BG="#000000"; PANEL="#131314"; EDGE="#343438"; MUTED="#aaa7a1"; PALE="#eeebe4"; COBALT="#92a9ff"; LOW="#8b8780"
FONTS={"mono":"/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf","monob":"/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf","body":"/usr/share/fonts/truetype/open-sans/OpenSans-Regular.ttf","sem":"/usr/share/fonts/truetype/open-sans/OpenSans-Semibold.ttf","bold":"/usr/share/fonts/truetype/open-sans/OpenSans-Bold.ttf","display":"/usr/share/fonts/truetype/open-sans/OpenSans-CondBold.ttf"}

LISBON = ZoneInfo("Europe/Lisbon")
ARCHIVE_OVERRIDES = {
    "#ff8b4b": "#bc6db4", "#f4bf57": "#d3d654", "#ff897c": "#de728d",
    "#e8a479": "#83c96d", "#ff574e": "#ec5d83", "#eda54a": "#aa83d6",
}
EMBER_COLORS = ("#ff6a32", "#ffab68", "#d94f17", "#ff8739", "#ffbd93", "#ed5e27")

def color_from_hls(h, l, s):
    return "#"+"".join(f"{round(c*255):02x}" for c in colorsys.hls_to_rgb(h,l,s))

def archive_color(color, used):
    color = ARCHIVE_OVERRIDES.get(color.lower(), color.lower())
    if not re.fullmatch(r"#[a-f0-9]{6}", color):
        raise ValueError(f"Bad session color: {color}")
    r,g,b = (int(color[i:i+2],16)/255 for i in (1,3,5))
    h,l,s = colorsys.rgb_to_hls(r,g,b)
    warm = s > .15 and 4 <= h*360 <= 49
    if not warm and color not in used: return color
    for j in range(len(used)+1):
        alt=color_from_hls(((h + .57 + j*.61803398875)%1)*.79+.15,
                           (.5,.61,.7)[j%3],.53)
        if alt not in used: return alt
    raise ValueError("No unused archive color")

def session_timestamp(entry, now):
    if len(entry) > 2 and entry[2]:
        stamp = datetime.fromisoformat(entry[2].replace("Z","+00:00"))
        if stamp.tzinfo is None: raise ValueError("Session timestamp needs a timezone")
        return stamp
    m = re.match(r"^(\d{2} [A-Z]{3} \d{2}:\d{2})", entry[0])
    if not m: return None
    local = now.astimezone(LISBON)
    stamp=datetime.strptime(f"{local.year} {m[1]}", "%Y %d %b %H:%M").replace(tzinfo=LISBON)
    if stamp > local+timedelta(days=2): stamp=stamp.replace(year=local.year-1)
    return stamp

def apply_palette(data, now, first_time):
    rendered, archive, normalized, ember = [], set(), [], []
    for j, entry in enumerate(data["sessions"]):
        label,color=entry[:2]
        stamp=session_timestamp(entry,now)
        color=archive_color(color,archive)
        archive.add(color)
        normalized.append([label,color,stamp.isoformat()] if stamp else [label,color])
        age=now-stamp.astimezone(timezone.utc) if stamp else None
        recent=age is not None and timedelta(0)<=age<=timedelta(hours=2)
        if j and (recent or j in first_time):
            k=len(ember)
            color=EMBER_COLORS[k] if k<len(EMBER_COLORS) else color_from_hls(.052+(k%7)*.006,.41+((k*17)%40)/100, .85)
            ember.append(j)
        rendered.append(color)
    data["sessions"]=normalized
    data["session_display_colors"]=rendered
    data["ember_session_indexes"]=ember
    data["rendered_at"]=now.isoformat()

RUSTY_FONTS = {
    "display":"Doto-Black.ttf", "body":"FamiljenGrotesk-Medium.ttf",
    "sem":"FamiljenGrotesk-Medium.ttf", "bold":"FamiljenGrotesk-Bold.ttf",
    "mono":"RedHatMono-Regular.ttf", "monob":"RedHatMono-Medium.ttf",
}
def load_rusty_fonts(folder):
    choices={k:Path(folder)/v for k,v in RUSTY_FONTS.items()}
    for path in set(choices.values()):
        ImageFont.truetype(str(path), 26)
    FONTS.update({k:str(v) for k,v in choices.items()})


def render(data, out):
    """Render one 16:9 Ember/Grid chart containing every launch task."""
    W,H=1920,1080
    img=Image.new("RGB",(W,H),"#0d0e10")
    d=ImageDraw.Draw(img)
    colors=data["session_display_colors"]
    hot=set(data["ember_session_indexes"])
    groups=data["groups"]
    all_rows=[r for _,rr in groups for r in rr]
    fonts={}
    def txt(x,y,s,size=24,font="body",color=PALE,anchor="lm",limit=None,suffix=""):
        def get(n):
            key=(font,n)
            if key not in fonts: fonts[key]=ImageFont.truetype(FONTS[font],n)
            return fonts[key]
        f=get(size)
        while limit and d.textlength(s+suffix,font=f)>limit and size>20:
            size-=1; f=get(size)
        if suffix and limit and d.textlength(s+suffix,font=f)>limit:
            while s and d.textlength(s.rstrip()+"…"+suffix,font=f)>limit:
                s=s[:-1]
            s=s.rstrip()+"…"
        s+=suffix
        if limit and d.textlength(s,font=f)>limit:
            raise ValueError(f"Text does not fit: {s}")
        d.text((x,y),s,font=f,fill=color,anchor=anchor)
    def score(r):
        total=r["base"]+sum(v for _,v in r["segments"])
        if not 0<=total<=100: raise ValueError(f"Bad score: {r['id']}")
        return total
    def bar(x,y,w,r):
        d.rounded_rectangle((x,y,x+w-1,y+12),radius=2,fill="#2b2c31")
        p=0
        for key,value in [(0,r["base"]),*r["segments"]]:
            a=x+round(w*p/100); p+=value; b=x+round(w*p/100)
            if b>a: d.rectangle((a,y,b-1,y+12),fill=colors[key])
        for mark in (25,50,75):
            if mark>p:
                t=x+round(w*mark/100)
                d.line((t,y+3,t,y+9),fill="#565761")
    stamp=data.get("asof","").replace("  /  "," · ")
    d.rectangle((35,26,39,86),fill=COBALT)
    txt(56,30,"RUSTY DAW   /   LAUNCH TRACKER",18,"monob",COBALT)
    txt(54,63,"Launch progress",53,"bold")
    txt(1879,35,stamp,21,"monob",MUTED,"rm")
    n=sum(score(r)==100 for r in all_rows)
    txt(1879,70,f"{len(all_rows)} TASKS   /   {n} AT 100%",26,"monob",PALE,"rm")
    d.line((36,94,1884,94),fill=EDGE)
    d.line((960,108,960,1031),fill=EDGE)
    cut=min(range(1,len(groups)),key=lambda i:abs(sum(len(rows)+1 for _,rows in groups[:i])-sum(len(rows)+1 for _,rows in groups[i:])))
    for x,column in zip((36,976),(groups[:cut],groups[cut:])):
        y=105
        for name,rows in column:
            d.rectangle((x,y,x+907,y+32),fill="#1c2335")
            txt(x+12,y+16,name,26,"bold",PALE)
            for pct in (0,25,50,75,100):
                txt(x+540+round(pct*2.88),y+17,str(pct),16,"mono",PALE,"mm")
            txt(x+901,y+17,"EST.",17,"monob",COBALT,"rm")
            y+=34
            for j,r in enumerate(rows):
                val=score(r)
                fresh=any(i in hot for i,_ in r["segments"])
                if fresh or j%2==0:
                    d.rectangle((x,y,x+907,y+24),fill="#262a39" if fresh else "#17181c")
                txt(x+12,y+12,r["id"],20,"monob",COBALT)
                txt(x+67,y+12,r["desc"],24,"body",PALE,limit=459)
                bar(x+540,y+6,288,r)
                txt(x+901,y+12,f"{val}%",24,"monob",PALE if val else MUTED,"rm")
                y+=25
            y+=8
        assert y<=1034
    d.line((36,1030,1884,1030),fill=EDGE)
    if hot: d.rectangle((37,1050,54,1064),fill=colors[min(hot)])
    txt(65,1057,"Orange: last two hours or first appearance. Other colors: earlier sessions.",22,"body")
    basis=data["note"].split(". ",1)[0].strip().rstrip(".")
    txt(1883,1057,basis,22,"body",MUTED,"rm",limit=960,suffix=". 0% = no progress recorded.")
    info=PngImagePlugin.PngInfo()
    info.add_text("Rusty launch chart dataset",json.dumps(data,ensure_ascii=True,separators=(",",":")))
    img.save(out,pnginfo=info,optimize=True)

def render_queue(data, out):
    """Render a high-resolution four-column chart without dropping queue rows."""
    W, H = 3840, 2160
    img = Image.new("RGB", (W, H), "#0d0e10")
    d = ImageDraw.Draw(img)
    fonts = {}

    def text(x, y, value, size=27, color=PALE, face="body", anchor="lm", limit=None):
        value = str(value)
        def font(n):
            key = (face, n)
            if key not in fonts:
                fonts[key] = ImageFont.truetype(FONTS[face], n)
            return fonts[key]
        f = font(size)
        while limit and d.textlength(value, font=f) > limit and size > 19:
            size -= 1
            f = font(size)
        if limit and d.textlength(value, font=f) > limit:
            raise ValueError(f"Queue text cannot fit: {value}")
        d.text((x, y), value, font=f, fill=color, anchor=anchor)

    rows = [(group, row) for group, rs in data["groups"] for row in rs]
    cols = min(4, len(rows))
    count = (len(rows) + cols - 1) // cols
    left, gap = 48, 24
    width = (W - left * 2 - gap * (cols - 1)) // cols
    colors = data["session_display_colors"]
    hot = set(data["ember_session_indexes"])
    text(left, 42, "RUSTY DAW   /   LAUNCH QUEUE", 28, COBALT, "monob")
    text(left, 99, "Launch progress", 72, PALE, "bold")
    text(W-left, 48, data["asof"].replace("  /  ", " · "), 31, MUTED, "monob", "rm")
    scored = sum(not r.get("unscored", False) for _, r in rows)
    text(W-left, 100, f"{len(rows)} BRIEFS   /   {scored} SCORED", 38, PALE, "monob", "rm")
    d.line((left, 148, W-left, 148), fill=EDGE)
    for col in range(cols):
        x = left + col * (width + gap)
        y = 175
        prev = None
        for j, (group, row) in enumerate(rows[col*count:(col+1)*count]):
            if group != prev:
                d.rounded_rectangle((x, y, x+width, y+37), fill="#1c2335", radius=4)
                cont = j == 0 and col and rows[col*count-1][0] == group
                text(x+10, y+18, group+(" (continued)" if cont else ""), 27, PALE, "bold")
                text(x+width-10, y+18, "EST.", 21, COBALT, "monob", "rm")
                prev = group
                y += 42
            fresh = any(key in hot for key, _ in row["segments"])
            if fresh or j % 2 == 0:
                d.rectangle((x, y, x+width, y+38), fill="#262a39" if fresh else "#17181c")
            text(x+10, y+19, row["id"], 25, COBALT, "monob")
            text(x+67, y+19, row["desc"], 28, limit=width-322)
            bx, bw = x+width-244, 170
            d.rounded_rectangle((bx, y+12, bx+bw, y+25), radius=3, fill="#2b2c31")
            total = 0
            for key, gain in [(0,row["base"]), *row["segments"]]:
                start = round(bw*total/100)
                total += gain
                end = round(bw*total/100)
                if end > start:
                    d.rectangle((bx+start,y+12,bx+end-1,y+25), fill=colors[key])
            if not 0 <= total <= 100:
                raise ValueError(f"Bad score: {row['id']}")
            text(x+width-9, y+19, "—" if row.get("unscored") else f"{total}%", 27, MUTED if row.get("unscored") else PALE, "monob", "rm")
            y += 41
        if y > H-91:
            raise ValueError("Launch Queue exceeds the single-image layout")
    d.line((left,H-80,W-left,H-80),fill=EDGE)
    text(left,H-44,"— = not yet scored, not zero. Orange = first published or recent. Scores are not release approval.",30,MUTED)
    text(W-left,H-44,f"QUEUES {rows[0][1]['id']}–{rows[-1][1]['id']}  /  SOURCE: ROSTER + VERIFIED EVIDENCE",25,COBALT,"monob","rm")
    info = PngImagePlugin.PngInfo()
    info.add_text("Rusty launch chart dataset", json.dumps(data, ensure_ascii=True,separators=(",",":")))
    img.save(out, pnginfo=info, optimize=True)


def breakdown(data):
    lines=['# Rusty launch scores','','Snapshot: '+data['asof'].replace('  /  ',' · ')+'.','',data['note'],'','These are last charted estimates. 0% means no verified progress charted.','','Source: [progress.json](progress.json). Do not edit this generated table separately.']
    if data.get("plan_id"):
        lines[6] = "These are scoped engineering estimates, not release readiness. A dash means not yet scored."
    for group,rows in data['groups']:
        columns = ['| Queue | Launch brief | Estimate | Evidence and remaining gates |','|:---|:---|---:|:---|'] if data.get('plan_id') else ['| ID | Launch task | Estimate |','|:---|:---|---:|']
        lines.extend(['','## '+group,'',*columns])
        for r in rows:
            title=r['desc'].replace('|',chr(92)+'|')
            total=r['base']+sum(v for _,v in r['segments'])
            if data.get("plan_id"):
                estimate = "—" if r.get("unscored") else f"{total}%"
                evidence = r.get("evidence", "").replace("|", chr(92) + "|")
                refs = []
                for url in r.get("sources", []):
                    pr = re.search(r"/pull/(\d+)$", url)
                    label = "#" + pr.group(1) if pr else ("Evidence report" if "/blob/" in url else "Evidence source")
                    refs.append(f"[{label}]({url})")
                refs = ", ".join(refs)
                lines.append(f"| {r['id']} | {title} | {estimate} | {evidence} {refs} |")
            else:
                lines.append(f"| {r['id']} | {title} | {total}% |")
    return chr(10).join(lines)+chr(10)

def validate_roster(data, roster):
    def identity(groups):
        return [(name, [(row["id"], row["desc"]) for row in rows]) for name, rows in groups]

    groups = identity(data["groups"])
    ids = [task_id for _, rows in groups for task_id, _ in rows]
    if len(groups) < 2 or not ids or not all(rows for _, rows in groups):
        raise ValueError("Expected at least two nonempty launch groups")
    if len(set(ids)) != len(ids):
        raise ValueError("Launch brief IDs must be unique")
    if roster is None:
        if data.get("plan_id"):
            raise ValueError("A versioned launch plan requires --roster")
        if len(ids) != 65:
            raise ValueError("Expected 65 legacy IDs or an explicit --roster")
        return
    if not roster.get("plan_id") or roster["plan_id"] != data.get("plan_id"):
        raise ValueError("Roster and dataset plan IDs do not match")
    if groups != identity(roster["groups"]):
        raise ValueError("Dataset must match the roster groups, brief IDs, order and titles")


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("patch",nargs="?",help="JSON patch: append sessions, set asof/note, append positive gains by stable task id")
    p.add_argument("--roster", type=Path, help="Verified ordered brief roster for a versioned plan")
    p.add_argument("--prior",help="Earlier chart PNG containing its embedded baseline")
    p.add_argument("--rendered-at",help="Optional ISO 8601 snapshot time, with timezone")
    p.add_argument("-o","--output",default="Rusty-Launch-Progress.png")
    p.add_argument("--font-dir", help="Directory holding the five static Rusty project fonts")
    p.add_argument("--dataset", type=Path, default=Path(__file__).resolve().parents[1] / "docs/launch-progress/progress.json")
    p.add_argument("--write-dataset", type=Path, help="Also write the exact PNG dataset as JSON")
    p.add_argument("--write-scores", type=Path, help="Also write the human-readable scores table")
    a=p.parse_args()
    fonts=Path(a.font_dir) if a.font_dir else Path(__file__).resolve().parents[1] / "assets/fonts"
    if a.font_dir or all((fonts / f).exists() for f in RUSTY_FONTS.values()):
        load_rusty_fonts(fonts)
    data=json.loads(a.dataset.read_text(encoding="utf-8")) if not a.prior else None
    now=datetime.fromisoformat(a.rendered_at.replace("Z","+00:00")) if a.rendered_at else datetime.now(timezone.utc)
    if now.tzinfo is None: raise ValueError("Render timestamp needs a timezone")
    now=now.astimezone(timezone.utc)
    first_time=set()
    if a.prior:
        with Image.open(a.prior) as prior: data=json.loads(prior.info["Rusty launch chart dataset"])
    try:
        roster = json.loads(a.roster.read_text(encoding="utf-8")) if a.roster else None
        validate_roster(data, roster)
    except (ValueError, KeyError, TypeError) as exc:
        p.error(str(exc))
    if a.patch:
        patch=json.loads(Path(a.patch).read_text(encoding="utf-8"))
        prior_count=len(data["sessions"])
        data["sessions"]+=patch.get("sessions",[])
        for k in ("asof","note"):
            if k in patch: data[k]=patch[k]
        lookup={r["id"]:r for _,rr in data["groups"] for r in rr}
        for key,pairs in patch.get("append",{}).items():
            if key not in lookup:
                p.error(f"Unknown launch task ID: {key}")
            seen=set()
            for session,pp in pairs:
                if type(session) is not int or not prior_count<=session<len(data["sessions"]):
                    p.error(f"New gain for {key} must reference a new session index, not {session}")
                if type(pp) is not int or pp<=0:
                    p.error(f"Gain for {key} must be a positive whole number of percentage points")
                if session in seen:
                    p.error(f"Duplicate gain for {key} in session {session}")
                seen.add(session)
                first_time.add(session)
            lookup[key]["segments"]+=pairs
            if pairs and data.get("plan_id"):
                evidence = patch.get("evidence", {}).get(key)
                if not isinstance(evidence, dict) or not evidence.get("summary") or not evidence.get("sources"):
                    p.error(f"Queue {key}: gains require an evidence summary and source links")
                lookup[key].update(unscored=False,evidence=evidence["summary"],sources=evidence["sources"])
    apply_palette(data,now,first_time)
    (render_queue if data.get("plan_id") else render)(data,a.output)
    if a.write_dataset:
        a.write_dataset.write_text(json.dumps(data,ensure_ascii=False,indent=2)+chr(10),encoding="utf-8")
    if a.write_scores:
        a.write_scores.write_text(breakdown(data),encoding="utf-8")
if __name__=="__main__":
    main()
