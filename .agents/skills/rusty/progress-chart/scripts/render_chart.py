#!/usr/bin/env python3
"""Deterministic Rusty 65-agent progress tracker, with append-only session contributions."""
import argparse, copy, json, colorsys, os, re, tempfile
from pathlib import Path
from datetime import datetime
from PIL import Image, ImageDraw, ImageFont

ORANGE = '#FF9B54'
GRAY = '#73676D'
TRACK = '#3A3338'
BG = '#101012'
PANEL = '#1A191C'
TEXT = '#EDE9E7'
MUTED = '#BDB6B6'
PALETTE = ['#D983BD','#F3C75F','#75D7A8','#65D8EA','#819DFE','#CAA0FB','#F37B88','#F79ACC','#B8DE71','#849DC9','#61B9A2','#B6B3FF','#F5EC88','#7AAAC5','#4EA5B4','#A9C6F0','#B891DB','#E8B3D9','#65C9B6','#D5C78B','#8BDBA1','#A7A1E3','#CD91B2','#6FB8ED','#99C58A','#D9C69B','#9AC6C5']
GROUPS = [
 ('01  Audio & recovery', ['010','020','030','040','050','060','070','080','090','092','095','100','110','120','130','140']),
 ('02  Core editing', ['150','160','170','180','190','200','201','210','220','230','240','250','260','270','280','290']),
 ('03  Instruments, MIDI & library', ['300','310','320','330','340','350','360','370','380','390','400','410','420','430','440','450']),
 ('04  Packaging & release', ['460','470','480','490','500','502','504','510','520','530','540','550','560','570','580','590','600'])]
IDS = [i for _, ids in GROUPS for i in ids]

def check(s):
    assert [r['id'] for r in s['rows']] == IDS, 'exact 65-agent roster/order required'
    sessions=s['sessions']; keys=[x['id'] for x in sessions]; colors=[x['color'].upper() for x in sessions]
    assert len(keys)==len(set(keys)) and len(colors)==len(set(colors)), 'duplicate session ID or color'
    assert all(re.fullmatch(r'#[0-9A-F]{6}',c) for c in colors), 'invalid hex color'
    assert keys[0]=='baseline' and colors[0]==GRAY, 'baseline must be muted gray'
    assert len(sessions)>=2 and colors[-1]==ORANGE and ORANGE not in colors[:-1], 'orange belongs to latest session only'
    for c in colors[1:-1]:
        rgb=[int(c[i:i+2],16)/255 for i in (1,3,5)]; h,ss,v=colorsys.rgb_to_hsv(*rgb)
        assert not (0.035<h<0.105 and ss>.28), 'historical orange hue not allowed'
    assert datetime.fromisoformat(s['as_of']).utcoffset() is not None, 'audit timestamp must have UTC offset'
    for r in s['rows']:
        assert r['title'].strip(), f"missing title {r['id']}"
        seg=r['segments']; assert set(seg)<=set(keys), f"unknown session {r['id']}"
        assert all(isinstance(v,(int,float)) and not isinstance(v,bool) and v>=0 for v in seg.values()), 'negative or nonnumeric segment'
        assert sum(seg.values())<=100.000001, f"over 100: {r['id']}"
    return s

def append(s, u):
    check(s); s=copy.deepcopy(s); sessions=s['sessions']; new=copy.deepcopy(u['session']);
    assert new['id'] not in {x['id'] for x in sessions}, 'duplicate session'
    assert datetime.fromisoformat(u['as_of'])>datetime.fromisoformat(s['as_of']), 'new session cutoff must advance'
    used={x['color'].upper() for x in sessions[:-1]}; old=next((x for x in PALETTE if x not in used),None)
    if old is None:
        for k in range(1,1000):
            h=(.19+k*.61803398875)%1
            if .035<h<.105: continue
            c='#'+''.join(f'{round(v*255):02X}' for v in colorsys.hsv_to_rgb(h,.35+(k%4)*.09,.82+(k%3)*.07))
            if c not in used and c!=ORANGE: old=c;break
    assert old, 'no distinct historical color available'
    sessions[-1]['color']=old; new['color']=ORANGE; sessions.append(new)
    s['as_of']=u['as_of'];s['period']=u.get('period',s['period']); s['notes']=u.get('notes',[]);s['sources']=u.get('sources',[])
    changes=u.get('updates',[]); ids=[x['id'] for x in changes]
    assert len(ids)==len(set(ids)) and set(ids)<=set(IDS), 'duplicate or invalid update row'
    updates={x['id']:x for x in changes}
    for r in s['rows']:
        r.pop('status',None);r.pop('evidence',None)
        if r['id'] not in updates:continue
        a=updates[r['id']]; d=a.get('delta',0)
        assert isinstance(d,(int,float)) and d>=0 and a.get('evidence','').strip(), 'delta must be nonnegative and evidence required'
        if d:r['segments'][new['id']]=d
        if a.get('status'):r['status']=a['status']
        r['evidence']=a['evidence'];r.setdefault('history',[]).append({'session':new['id'],'delta':d,'evidence':a['evidence'],'status':a.get('status','')})
    return check(s)

def font(sz,b=False):
    names=['DejaVuSans-Bold.ttf' if b else 'DejaVuSans.ttf', '/usr/share/fonts/truetype/dejavu/'+('DejaVuSans-Bold.ttf' if b else 'DejaVuSans.ttf'), 'Arial Bold.ttf' if b else 'Arial.ttf']
    for n in names:
        try:return ImageFont.truetype(n,sz)
        except OSError:pass
    return ImageFont.load_default(size=sz)

def render(s, output):
    check(s); W=2600; M=28; G=24; PW=(W-2*M-G)//2; rowh=37; header=47; ph=header+17*rowh+20
    notes=s.get('notes',[]); sessions=s['sessions']; latest=sessions[-1]['id']; lookup={r['id']:r for r in s['rows']}
    im=Image.new('RGB',(W,1900),BG); d=ImageDraw.Draw(im)
    f_brand=font(40,True);f_title=font(35,True);f_date=font(30,True);f_audit=font(23);f_leg=font(23);f_panel=font(29,True);f_col=font(22,True);f_id=font(24,True);f_row=font(25);f_row_b=font(25,True);f_pct=font(26,True);f_note=font(21)
    def width(t,f):return d.textlength(str(t),font=f)
    def text(x,y,t,f,c=TEXT,anchor=None):d.text((x,y),str(t),font=f,fill=c,anchor=anchor)
    def fit(t,f,maxwidth):
        if width(t,f)<=maxwidth:return t,f
        for sz in range(f.size-1,18,-1):
            ff=font(sz,f==f_row_b)
            if width(t,ff)<=maxwidth:return t,ff
        while t and width(t+'…',ff)>maxwidth:t=t[:-1]
        return t+'…',ff
    text(M,17,'RUSTY',f_brand,ORANGE); tx=M+width('RUSTY',f_brand)+28
    text(tx,21,s.get('title','Development progress'),f_title); tx+=width(s.get('title','Development progress'),f_title)+35
    text(tx,25,s['period'],f_date)
    cutoff=datetime.fromisoformat(s['as_of']);text(W-M,30,cutoff.strftime('Audit %d %b %Y  %H:%M')+' · Lisbon',f_audit,MUTED,'ra')
    x=M;y=76;line_h=34
    for se in sessions:
        label=se['label']; item=26+width(label,f_leg)+26
        if x+item>W-M:x=M;y+=line_h
        d.rounded_rectangle((x,y+5,x+20,y+21),radius=4,fill=se['color']);text(x+27,y,label,f_leg);x+=item
    top=y+line_h+13
    for gi,(name,ids) in enumerate(GROUPS):
        col=gi%2; rr=gi//2; px=M+col*(PW+G); py=top+rr*(ph+G)
        d.rounded_rectangle((px,py,px+PW,py+ph),radius=19,fill=PANEL)
        d.line((px+16,py+header,px+PW-16,py+header),fill='#37343A',width=2)
        text(px+18,py+10,name,f_panel); delta_x=px+PW-423; bar_x=px+PW-401; bar_w=292; pct_x=px+PW-18
        text(delta_x,py+15,'SESSION Δ',f_col,MUTED,'ra');text(pct_x,py+15,'NOW',f_col,MUTED,'ra')
        for j,rid in enumerate(ids):
            r=lookup[rid]; seg=r['segments']; total=sum(seg.values()); new=seg.get(latest,0); status=r.get('status',''); active=new>0 or bool(status)
            cy=py+header+rowh*j+rowh//2+2
            if active:d.rounded_rectangle((px+10,cy-rowh//2+2,px+PW-10,cy+rowh//2-2),radius=5,fill='#38291F')
            text(px+22,cy,rid,f_id,MUTED,'lm'); label=r['title']; ff=f_row_b if active else f_row
            label,ff=fit(label,ff,delta_x-(px+92)-145);text(px+92,cy,label,ff,TEXT,'lm')
            delta=(f'+{new:g} pp' if new else status if status else '—')
            delta,df=fit(delta,f_col,145);text(delta_x,cy,delta,df,ORANGE if active else MUTED,'rm')
            h=17; y0=cy-h//2; d.rounded_rectangle((bar_x,y0,bar_x+bar_w,y0+h),radius=5,fill=TRACK)
            # Render exact cumulative widths; use a mask so ends are rounded and internal boundaries square.
            mask=Image.new('L',(bar_w+1,h+1),0); md=ImageDraw.Draw(mask);md.rounded_rectangle((0,0,bar_w,h),radius=5,fill=255)
            strip=Image.new('RGB',(bar_w+1,h+1),TRACK); sd=ImageDraw.Draw(strip); pos=0
            for se in sessions:
                val=seg.get(se['id'],0)
                if val:
                    left=round(pos*bar_w/100); right=round((pos+val)*bar_w/100); sd.rectangle((left,0,max(left,right-1),h),fill=se['color']); pos+=val
            im.paste(strip,(bar_x,y0),mask)
            pct=f'{total:g}%';text(pct_x,cy,pct,f_pct,ORANGE if active else TEXT,'rm')
    foot=top+2*ph+G+18
    def wrap_note(note, maxw):
        words=note.split(); lines=[]; line=''
        for word in words:
            cand=(line+' '+word).strip()
            if width(cand,f_note)>maxw and line:lines.append(line);line=word
            else:line=cand
        if line:lines.append(line)
        return lines
    for note in notes:
        for ln in wrap_note(note,W-2*M):text(M,foot,ln,f_note,MUTED);foot+=29
    total_h=foot+18; im=im.crop((0,0,W,total_h)); Path(output).parent.mkdir(parents=True,exist_ok=True);im.save(output)

def atomic_json(path,s):
    p=Path(path);p.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile('w',encoding='utf-8',dir=p.parent,delete=False) as t:
        json.dump(s,t,ensure_ascii=False,indent=2);t.write('\n');n=t.name
    os.replace(n,p)

def main():
    p=argparse.ArgumentParser();p.add_argument('snapshot');p.add_argument('--append');p.add_argument('--write-snapshot');p.add_argument('--output',required=True);a=p.parse_args()
    s=check(json.loads(Path(a.snapshot).read_text()))
    if a.append:s=append(s,json.loads(Path(a.append).read_text()))
    if a.write_snapshot:atomic_json(a.write_snapshot,s)
    render(s,a.output)
if __name__=='__main__':main()
