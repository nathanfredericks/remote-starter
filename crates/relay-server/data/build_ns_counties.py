import json, sys, math
src, out = sys.argv[1], sys.argv[2]
d = json.load(open(src))
TOL = 0.0008  # ~65-90 m

def dp(pts, tol):
    if len(pts) < 3: return pts
    keep=[False]*len(pts); keep[0]=keep[-1]=True; stack=[(0,len(pts)-1)]
    while stack:
        a,b=stack.pop(); ax,ay=pts[a]; bx,by=pts[b]; dx,dy=bx-ax,by-ay; L=dx*dx+dy*dy
        best,bi=0,None
        for i in range(a+1,b):
            px,py=pts[i]
            if L==0: dd=(px-ax)**2+(py-ay)**2
            else:
                t=max(0,min(1,((px-ax)*dx+(py-ay)*dy)/L)); dd=(px-ax-t*dx)**2+(py-ay-t*dy)**2
            if dd>best: best,bi=dd,i
        if bi is not None and best>tol*tol:
            keep[bi]=True; stack+= [(a,bi),(bi,b)]
    return [p for p,k in zip(pts,keep) if k]

feats=[]; raw={}
for f in d['features']:
    p=f['properties']; polys=[]
    for poly in f['geometry']['coordinates']:
        rings=[]
        for ring in poly:
            s=dp([(round(x,5),round(y,5)) for x,y in ring], TOL)
            if len(s)>=4: rings.append([list(c) for c in s])
        if rings and len(rings[0])>=4: polys.append(rings)
    raw.setdefault(p['county'],[]).append(f['geometry']['coordinates'])
    feats.append({"type":"Feature","properties":{"county":p['county'],"name":p['fullname'],"kind":p['featdesc']},
                  "geometry":{"type":"MultiPolygon","coordinates":polys}})
json.dump({"type":"FeatureCollection","features":feats}, open(out,'w'), separators=(',',':'))

# key points from full-resolution data
def verts(county):
    s=set()
    for mp in raw[county]:
        for poly in mp:
            for x,y in poly[0]: s.add((round(x,4),round(y,4)))
    return s
def near(a,b,eps=0.004):
    # points of a within eps of some point in b (grid hash)
    g={}
    for x,y in b: g.setdefault((int(x/eps),int(y/eps)),[]).append((x,y))
    r=[]
    for x,y in a:
        k=(int(x/eps),int(y/eps))
        for dx in (-1,0,1):
            for dy in (-1,0,1):
                for q in g.get((k[0]+dx,k[1]+dy),[]):
                    if abs(q[0]-x)<eps and abs(q[1]-y)<eps: r.append((x,y)); break
    return set(r)
col,pic,guy,hal=verts('Colchester'),verts('Pictou'),verts('Guysborough'),verts('Halifax')
quad=near(near(near(col,pic),guy),hal)
print('quad junction candidates',sorted(quad)[:5])
q,l=verts('Queens'),verts('Lunenburg')
ql=near(q,l)
top=max(ql,key=lambda p:p[1]); print('Queens-Lunenburg top', top, 'n',len(ql))
