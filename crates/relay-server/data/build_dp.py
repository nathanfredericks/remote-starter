import math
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

