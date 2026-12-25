import json, math, sys
src, out, tol = sys.argv[1], sys.argv[2], float(sys.argv[3])
from build_dp import dp
ZONE = {'Halifax':1,'Hants':1,'Kings':2,'Lunenburg':2,'Queens':3,'Shelburne':3,'Yarmouth':3,'Digby':3,
        'Cumberland':4,'Guysborough':5,'Antigonish':5,'Pictou':5,'Cape Breton':6,'Victoria':6,'Richmond':6}
CLIFTON=(-63.44846,45.33289); JUNCTION=(-62.7159,45.2747)
QLTOP=(-64.9480,44.5363)
NWPT=(QLTOP[0]-1.0/math.cos(math.radians(44.6)), QLTOP[1]+1.0)  # bearing 315 deg
AREA_C=[[-61.327,45.643],[-61.327,45.675],[-61.418,45.648],[-61.378,45.640],[-61.327,45.643]]
def side(p,a,b):  # >0 left of a->b (in local km)
    k=math.cos(math.radians(45))
    return ((b[0]-a[0])*k)*(p[1]-a[1]) - (b[1]-a[1])*((p[0]-a[0])*k)
def clip(ring,a,b,keep_left):
    out=[]; n=len(ring)
    inside=lambda p: (side(p,a,b)>=0)==keep_left
    for i in range(n-1):
        p,q=ring[i],ring[i+1]; ip,iq=inside(p),inside(q)
        if ip: out.append(p)
        if ip!=iq:
            sp,sq=side(p,a,b),side(q,a,b); t=sp/(sp-sq)
            out.append([p[0]+t*(q[0]-p[0]), p[1]+t*(q[1]-p[1])])
    if out and out[0]!=out[-1]: out.append(out[0])
    return out if len(out)>=4 else None
d=json.load(open(src)); feats=[]
def add(zone,county,name,poly):
    rings=[ [ [round(x,5),round(y,5)] for x,y in dp([tuple(c) for c in r],tol)] for r in poly]
    rings=[r for r in rings if len(r)>=4]
    if rings: feats.append({"type":"Feature","properties":{"zone":zone,"county":county,"name":name},"geometry":{"type":"Polygon","coordinates":rings}})
for f in d['features']:
    c=f['properties']['county']; nm=f['properties']['fullname']
    for poly in f['geometry']['coordinates']:
        if c in ZONE: add(ZONE[c],c,nm,poly)
        elif c=='Colchester':
            # south of line A (Clifton -> junction) is zone 1; a->b runs west->east, south = right side
            for zone,left in ((5,True),(1,False)):
                rings=[clip(r,CLIFTON,JUNCTION,left) for r in poly]
                if rings[0]: add(zone,c,nm,[r for r in rings if r])
        elif c=='Annapolis':
            # line B from QLTOP to NW; east of it (right side going NW) is zone 2
            for zone,left in ((3,True),(2,False)):
                rings=[clip(r,QLTOP,NWPT,left) for r in poly]
                if rings[0]: add(zone,c,nm,[r for r in rings if r])
        elif c=='Inverness':
            add(5 if nm=='Town of Port Hawkesbury' else 6, c, nm, poly)
feats.append({"type":"Feature","properties":{"zone":5,"county":"Inverness","name":"Port Hawkesbury area east of the town (approximate, s.13(1)(e)(vi))","overlay":True},"geometry":{"type":"Polygon","coordinates":[AREA_C]}})
json.dump({"type":"FeatureCollection","features":feats},open(out,'w'),separators=(',',':'))
import collections
print(len(feats), collections.Counter(x['properties']['zone'] for x in feats), sum(len(r) for x in feats for r in x['geometry']['coordinates']),'points')
