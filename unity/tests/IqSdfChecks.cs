using System;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using Icosa.Fidget;
using UnityEngine;

static partial class ShapeLibraryChecks
{
    static void IqChecks()
    {
        var s = new ShapeBuilder();
        var p = IqSdf.Point(s);
        var random = new System.Random(7132);
        var points = Enumerable.Range(0,60).Select(_ => new Vector3(
            (float)random.NextDouble()*4-2, (float)random.NextDouble()*4-2, (float)random.NextDouble()*4-2)).ToArray();
        int probes = 0, overloads = 0;
        foreach (var method in typeof(IqSdf).GetMethods(BindingFlags.Public|BindingFlags.Static).Where(m => m.Name != "Point" && m.Name != "opTx"))
        {
            var builder = new ShapeBuilder();
            var args = method.GetParameters().Select(a => IqArgument(a,builder)).ToArray();
            Expression expression;
            try { expression = (Expression)method.Invoke(null,args); }
            catch (TargetInvocationException e) { throw new Exception("Could not construct " + method, e.InnerException); }
            using (builder.Compile(expression)) { }
            foreach (var point in points)
            {
                float value = Value(expression,point);
                if (!float.IsFinite(value)) throw new Exception($"{method} is undefined at valid probe {point}: {value}");
                probes++;
            }
            overloads++;
        }
        // Independent distances for shared primitives, at random positions.
        var sphere = IqSdf.sdSphere(p,0.8f);
        var box = IqSdf.sdBox(p,new Expression3(1,0.7f,0.9f));
        var cylinder = IqSdf.sdCappedCylinder(p,0.6f,0.8f);
        var capsule = IqSdf.sdCapsule(p,new Expression3(0,-0.5f,0),new Expression3(0,0.5f,0),0.3f);
        var torus = IqSdf.sdTorus(p,new Expression2(0.8f,0.2f));
        var polygon = IqSdf.sdPolygon(new[]{new Expression2(-1,-0.7f),new Expression2(1,-0.7f),new Expression2(1,0.7f),new Expression2(-1,0.7f)},p.xy);
        var ellipse = IqSdf.sdEllipse(p.xy,new Expression2(1.3f,0.7f));
        var bezier = IqSdf.sdBezier(p.xy,new Expression2(-1,0),new Expression2(0,1),new Expression2(1,0));
        var tunnel = s.Tunnel(new Expression2(0.5f, 0.45f));
        foreach (var q in points)
        {
            Near(Value(sphere,q),MathF.Sqrt(q.x*q.x+q.y*q.y+q.z*q.z)-0.8f);
            Near(Value(box,q),NumericBox(q,new Vector3(1,0.7f,0.9f)));
            float radial = MathF.Sqrt(q.x*q.x+q.z*q.z);
            float dx=radial-0.6f,dy=MathF.Abs(q.y)-0.8f;
            Near(Value(cylinder,q),MathF.Sqrt(MathF.Max(dx,0)*MathF.Max(dx,0)+MathF.Max(dy,0)*MathF.Max(dy,0))+MathF.Min(MathF.Max(dx,dy),0));
            float capY=q.y-Math.Clamp(q.y,-0.5f,0.5f);
            Near(Value(capsule,q),MathF.Sqrt(q.x*q.x+capY*capY+q.z*q.z)-0.3f);
            Near(Value(torus,q),MathF.Sqrt((radial-0.8f)*(radial-0.8f)+q.y*q.y)-0.2f);
            Near(Value(polygon,q),NumericBox(new Vector3(q.x,q.y,0),new Vector3(1,0.7f,100)));
            // Evaluate IQ's original distance independently of the expression graph.
            var xTunnel = MathF.Abs(q.x);
            var yTunnel = -q.y;
            var floor = yTunnel - 0.45f;
            var outsideWidth = MathF.Max(xTunnel - 0.5f, 0);
            var side = yTunnel > 0 ? xTunnel - 0.5f : MathF.Sqrt(q.x*q.x + q.y*q.y) - 0.5f;
            var belowFloor = MathF.Max(floor, 0);
            var original = MathF.Sqrt(MathF.Min(outsideWidth*outsideWidth + floor*floor, side*side + belowFloor*belowFloor));
            Near(Value(tunnel,q), MathF.Max(side, floor) < 0 ? -original : original);
            // Numerical minimization is independent of IQ's closed-form roots.
            float ellipseDistance = MinCurve(t => {
                double x=1.3*Math.Cos(t)-Math.Abs(q.x),y=0.7*Math.Sin(t)-Math.Abs(q.y);
                return x*x+y*y;
            },0,Math.PI/2);
            ellipseDistance *= q.x*q.x/(1.3f*1.3f)+q.y*q.y/(0.7f*0.7f)<1 ? -1 : 1;
            Approx(Value(ellipse,q),ellipseDistance,0.0005f,"ellipse closest point");
            float bezierDistance = MinCurve(t => {
                double x=2*t-1-q.x,y=2*t*(1-t)-q.y;
                return x*x+y*y;
            },0,1);
            Approx(Value(bezier,q),bezierDistance,0.0005f,"Bezier closest point");
        }
        // Surface/interior boundary regressions and important API conventions.
        var endpointFrustum = IqSdf.sdCappedCone(p, new Expression3(0), new Expression3(1, 2, 3), 0.25f, 0.4f);
        Near(Value(endpointFrustum, new Vector3(0.9f, 1.8f, 2.7f)), -0.1f * MathF.Sqrt(14));
        var uncutSphere = s.CutSphere(1, -1);
        var uncutDisk = s.CutCircle(1, -1);
        var hollowPole = s.CutHollowSphere(1, -1, 0.1f);
        Near(Value(hollowPole, new Vector3(0, 1, 0)), 1.9f);
        Near(Value(hollowPole, new Vector3(0, -1, 0)), -0.1f);
        Near(Value(hollowPole, new Vector3(0.04f, 1, 0)), MathF.Sqrt(4 + 0.04f*0.04f) - 0.1f);
        foreach (float y in new[] { -2f, -1f, -0.5f, 0f, 0.5f, 1f, 2f })
        {
            var axis = new Vector3(0, y, 0);
            Near(Value(uncutSphere, axis), MathF.Abs(y) - 1);
            Near(Value(uncutDisk, axis), MathF.Abs(y) - 1);
        }
        Near(Value(IqSdf.sdBoxFrame(p,new Expression3(1),0.1f),new Vector3(0.9f,0.9f,0)),-0.1f);
        Near(Value(IqSdf.sdBoxFrame(p,new Expression3(1),0.1f),Vector3.zero),MathF.Sqrt(2)*0.8f);
        Near(Value(IqSdf.sdRoundBox(p,new Expression3(1),0.2f),Vector3.zero),-1);
        Near(Value(IqSdf.sdEllipse(p.xy,new Expression2(1.3f,0.7f)),Vector3.zero),-0.7f);
        var horizontalEllipse = s.Ellipse(new Expression2(2, 1));
        var verticalEllipse = s.Ellipse(new Expression2(1, 2));
        Near(Value(horizontalEllipse, new Vector3(1.5f, 0, 0)), -0.5f);
        Near(Value(verticalEllipse, new Vector3(0, -1.5f, 0)), -0.5f);
        Near(Value(horizontalEllipse, new Vector3(0.75f, 0, 0)), -MathF.Sqrt(0.8125f));
        Near(Value(horizontalEllipse, new Vector3(2.5f, 0, 0)), 0.5f);
        var cross = s.BlobbyCross(0.5f);
        Near(Value(cross, new Vector3(0.5f, 0.5f, 0)), 0.5f);
        Near(Value(cross, new Vector3(-0.5f, 0.5f, 0)), 0.5f);
        Near(Value(IqSdf.sdEllipse(p.xy,new Expression2(1)),new Vector3(2,0,0)),1);
        foreach (float curvature in new[] { 0.03f, 0.12f, 0.5f })
            Near(Value(s.Hyperbola(curvature, 0.7f), Vector3.zero), MathF.Sqrt(2 * curvature));
        var arc = s.ParabolaSegment(1, 1);
        Near(Value(arc, new Vector3(0.5f, 0.75f, 0)), 0);
        Near(Value(arc, new Vector3(1, 0, 0)), 0);
        foreach (float y in new[] { -3.1f, -3f, -2.9f })
            Near(Value(arc, new Vector3(2, y, 0)), MathF.Sqrt(1 + y*y));
        Near(Value(IqSdf.sdBezier(p.xy,new Expression2(-1,0),new Expression2(0,0),new Expression2(1,0)),new Vector3(0,1,0)),1);
        Near(Value(IqSdf.opSubtraction(-1,0.4f),Vector3.zero),1);
        Near(Value(IqSdf.opSmoothUnion(s.X,s.Y,0.2f),Vector3.zero),-0.2f);
        Near(Value(IqSdf.opTwist(q => q.y,p,2),new Vector3(1,0.4f,0.8f)),0.4f);
        Near(Value(IqSdf.opScale(p,2,q => IqSdf.sdSphere(q,1)),new Vector3(3,0,0)),1);
        var nonSymmetric = IqSdf.opSymX(p,q => IqSdf.sdSphere(q-new Expression3(0.7f,0,0),0.2f));
        Near(Value(nonSymmetric,new Vector3(-0.7f,0,0)),-0.2f);
        Reject(() => IqSdf.sdPolygon(Array.Empty<Expression2>(),p.xy));
        Reject(() => IqSdf.sdStar(p.xy,1,2,2));
        // Native meshing and analytic normals exercise evaluation/interval/gradient
        // behavior, beyond the independent scalar graph interpreter above.
        NativeIqMesh(s,IqSdf.sdBoxFrame(p,new Expression3(0.7f),0.1f),"box frame");
        NativeIqMesh(s,IqSdf.sdRoundedCylinder(p,0.6f,0.15f,0.7f),"rounded cylinder");
        NativeIqMesh(s,IqSdf.sdCappedCone(p,0.7f,0.6f,0.25f),"frustum");
        NativeIqMesh(s,IqSdf.opExtrusion(p,q => IqSdf.sdStar(q,0.65f,5,3),0.2f),"extruded star");
        NativeIqMesh(s,IqSdf.opExtrusion(p,q => IqSdf.sdEllipse(q,new Expression2(0.7f,0.4f)),0.2f),"extruded ellipse");
        NativeIqMesh(s,IqSdf.opTwist(q => IqSdf.sdBox(q,new Expression3(0.5f,0.7f,0.4f)),p,0.7f),"twisted box");
        Console.WriteLine($"PASS: IQ {overloads} overloads compiled natively; {probes} finite probes; independent distance/closest-point checks; six native meshes with surface normals");
        CheckSharpPrimitiveMeshes(s);
        CheckTunnelWallNormals(s, tunnel);
    }

    static unsafe void CheckTunnelWallNormals(ShapeBuilder builder, Expression profile)
    {
        using var shape = builder.Compile(builder.ExtrudeZExact(profile, -0.12f, 0.12f));
        var mesher = shape.CreateMesher();
        IntPtr mesh = IntPtr.Zero;
        try
        {
            // The Architectural example's fitted sampling grid reproduces the flipped wall normals.
            var center = new Vector3(-0.00000035762787f, -0.035000503f, -0.0000003874302f);
            var extent = new Vector3(1.0599996f, 1.1019999f, 0.4239999f);
            var bounds = new Native.Bounds { Min = center - extent, Max = center + extent };
            var options = new Native.Sampling { Depth = 7, RegularBounds = 1 };
            Native.Check(Native.fidget_mesher_sample_v3(mesher, null, 0, in bounds, options, out _, out mesh), "tunnel mesh");
            Native.Check(Native.fidget_mesh_prepare_surface_normals(mesher, mesh), "tunnel normals");
            Native.Check(Native.fidget_mesh_get_counts(mesh, out var counts), "tunnel counts");
            var vertices = new Vector3[counts.Vertices];
            var indices = new uint[counts.Indices];
            var normals = new Vector3[counts.Vertices];
            fixed (Vector3* positions = vertices)
            fixed (uint* triangles = indices)
            fixed (Vector3* renderNormals = normals)
            {
                Native.Check(Native.fidget_mesh_copy_to(mesh, positions, counts.Vertices, triangles, counts.Indices, out _), "tunnel buffers");
                Native.Check(Native.fidget_mesh_write_normals(mesh, renderNormals, counts.Vertices), "tunnel normal buffer");
            }

            int checkedFaces = 0;
            for (int i = 0; i < indices.Length; i += 3)
            {
                var a = vertices[indices[i]];
                var b = vertices[indices[i + 1]];
                var c = vertices[indices[i + 2]];
                var centroid = (a + b + c) / 3f;
                float side = MathF.Abs(centroid.x) - 0.5f;
                if (centroid.y >= 0 || side <= MathF.Max(-centroid.y - 0.45f, MathF.Abs(centroid.z) - 0.12f) ||
                    Vector3.Cross(b - a, c - a).sqrMagnitude < 1e-16f)
                    continue;

                float outward = MathF.Sign(centroid.x);
                for (int corner = 0; corner < 3; corner++)
                    Approx(normals[indices[i + corner]].x * outward, 1, 0.01f, "tunnel wall normal");
                checkedFaces++;
            }
            if (checkedFaces == 0) throw new Exception("No tunnel wall faces were checked");
            Console.WriteLine($"PASS: {checkedFaces} tunnel wall faces retain outward normals");
        }
        finally
        {
            Native.fidget_mesh_free(mesh);
            Native.fidget_mesher_free(mesher);
        }
    }

    static void CheckSharpPrimitiveMeshes(ShapeBuilder builder)
    {
        var rim = Enumerable.Range(0, 64).Select(i =>
        {
            float angle = i * MathF.Tau / 64;
            var normal = new Vector3(MathF.Cos(angle), 1, MathF.Sin(angle));
            return (point: normal * 0.5f, normal);
        }).ToArray();
        var edge = Enumerable.Range(-7, 15).Select(i =>
            (point: new Vector3(0.5f, 0.5f, i * 0.05f), normal: new Vector3(1, 1, 0))).ToArray();
        foreach (float phase in new[] { 0f, 0.006f })
        {
            CheckSharpEdge(builder, builder.CylinderExact(0.5f, 0.5f), rim, phase, "cylinder rim");
            CheckSharpEdge(builder, builder.BoxExact(new Expression3(0.5f)), edge, phase, "box edge");
        }
        Console.WriteLine("PASS: exact cylinder rim and box edge at depth 7 across two grid offsets");
    }

    static unsafe void CheckSharpEdge(ShapeBuilder builder, Expression field,
        (Vector3 point, Vector3 normal)[] probes, float phase, string name)
    {
        using var shape = builder.Compile(field);
        var mesher = shape.CreateMesher();
        IntPtr mesh = IntPtr.Zero;
        try
        {
            var offset = new Vector3(phase, phase * 0.37f, -phase * 0.2f);
            var extent = new Vector3(1.3f, 1.24f, 1.3f);
            var bounds = new Native.Bounds { Min = offset - extent, Max = offset + extent };
            var options = new Native.Sampling { Depth = 7, MaxCells = 1_000_000, RegularBounds = 1 };
            Native.Check(Native.fidget_mesher_sample_v3(mesher, null, 0, in bounds, options, out _, out mesh), name);
            Native.Check(Native.fidget_mesh_get_counts(mesh, out var counts), name + " counts");
            var vertices = new Vector3[counts.Vertices];
            var indices = new uint[counts.Indices];
            fixed (Vector3* positions = vertices)
            fixed (uint* triangles = indices)
                Native.Check(Native.fidget_mesh_copy_to(mesh, positions, counts.Vertices, triangles, counts.Indices, out _), name + " buffers");

            foreach (var (point, normal) in probes)
            {
                var direction = -normal.normalized;
                var origin = point - direction * 0.05f;
                float hit = float.PositiveInfinity;
                for (int i = 0; i < indices.Length; i += 3)
                {
                    var a = vertices[indices[i]];
                    var e1 = vertices[indices[i + 1]] - a;
                    var e2 = vertices[indices[i + 2]] - a;
                    var cross = Vector3.Cross(direction, e2);
                    float determinant = Vector3.Dot(e1, cross);
                    if (MathF.Abs(determinant) < 1e-10f) continue;
                    var relative = origin - a;
                    float u = Vector3.Dot(relative, cross) / determinant;
                    var q = Vector3.Cross(relative, e1);
                    float v = Vector3.Dot(direction, q) / determinant;
                    if (u < -1e-5f || v < -1e-5f || u + v > 1.00001f) continue;
                    float t = Vector3.Dot(e2, q) / determinant;
                    if (t >= 0) hit = MathF.Min(hit, t);
                }
                Approx(hit, 0.05f, 0.002f, $"{name} at {point}, grid offset {phase}");
            }
        }
        finally
        {
            Native.fidget_mesh_free(mesh);
            Native.fidget_mesher_free(mesher);
        }
    }
    static void Approx(float a,float b,float tolerance,string name)
    {
        if(!float.IsFinite(a)||MathF.Abs(a-b)>tolerance) throw new Exception($"{name}: {a} != {b}");
        count++;
    }
    static float NumericBox(Vector3 p,Vector3 extents)
    {
        float x=MathF.Abs(p.x)-extents.x,y=MathF.Abs(p.y)-extents.y,z=MathF.Abs(p.z)-extents.z;
        return MathF.Sqrt(MathF.Max(x,0)*MathF.Max(x,0)+MathF.Max(y,0)*MathF.Max(y,0)+MathF.Max(z,0)*MathF.Max(z,0))+MathF.Min(MathF.Max(x,MathF.Max(y,z)),0);
    }
    static float MinCurve(Func<double,double> squaredDistance,double lo,double hi)
    {
        // Bracket the global minimum before refining: some profiles have several
        // stationary points, so a single unbracketed search would be misleading.
        const int samples=256;
        double step=(hi-lo)/samples,best=lo,bestDistance=squaredDistance(lo);
        for(int i=1;i<=samples;i++) { double t=lo+i*step,d=squaredDistance(t); if(d<bestDistance) {best=t;bestDistance=d;} }
        double a=Math.Max(lo,best-step),b=Math.Min(hi,best+step);
        for(int i=0;i<70;i++) { double l=a+(b-a)/3,r=b-(b-a)/3; if(squaredDistance(l)<squaredDistance(r)) b=r; else a=l; }
        return (float)Math.Sqrt(Math.Min(bestDistance,squaredDistance((a+b)/2)));
    }
    static object IqArgument(ParameterInfo parameter,ShapeBuilder s)
    {
        var type=parameter.ParameterType;string name=parameter.Name;string method=parameter.Member.Name;
        if(type==typeof(Expression2[])) return new[]{new Expression2(-0.8f,-0.5f),new Expression2(0.8f,-0.5f),new Expression2(0,0.8f)};
        if(type==typeof(int)) return 5;
        if(type==typeof(Expression))
        {
            if((name=="a"||name=="b")&&method.StartsWith("op")) return name=="a" ? s.X : s.Y;
            float value=name switch {
                "r"=>0.8f,"radius"=>0.2f,"r1" or "ra"=>0.65f,"r2" or "rb"=>0.25f,
                "h"=>method.Contains("Cut")?0.2f:method=="sdRoundedCross"?0.6f:1.1f,
                "he"=>method=="sdEgg"?1.2f:0.7f,"bu"=>0.6f,"th" or "thickness" or "t" or "e" or "chamfer"=>0.15f,
                "k"=>0.6f,"n"=>5,"m"=>3,"s" or "scale"=>1.3f,"spacing"=>1.5f,
                "la" or "le" or "wi" or "w"=>0.7f,"lb"=>0.5f,"sk"=>0.2f,"d"=>0.7f,"tb"=>0.4f,"o"=>0.4f,
                "field"=>0.3f,_=>0.3f};
            return (Expression)value;
        }
        if(type==typeof(Expression4)) return new Expression4(0.1f,0.2f,0.15f,0.25f);
        if(type==typeof(Expression2))
        {
            if(name=="p"||name=="pos") return new Expression2(s.X,s.Y);
            if(name=="ab") return new Expression2(1.3f,0.7f);
            if(name=="sc"||name=="c") return new Expression2(0.6f,0.8f);
            if(name=="n") return new Expression2(0.8f,0.6f);
            if(name=="a"||name=="p0"||name=="A") return new Expression2(-0.8f,-0.3f);
            if(name=="p2"||name=="C") return new Expression2(0.8f,-0.2f);
            if(name=="B") return new Expression2(0.1f,0.9f);
            if(name=="p1") return new Expression2(0,0.9f);
            if(name=="b"&&(method=="sdOrientedBox"||method=="sdSegment"||method=="sdOrientedVesica")) return new Expression2(0.8f,0.4f);
            if(name=="t") return new Expression2(0.8f,0.2f);
            return new Expression2(0.8f,0.6f);
        }
        if(type==typeof(Expression3))
        {
            if(name=="p"||name=="p2") return IqSdf.Point(s);
            if(name=="n") return new Expression3(0,1,0);
            if(name=="c" && method=="sdCylinder") return new Expression3(0,0,0.6f);
            if(method=="udTriangle"||method=="udQuad") return name switch {
                "a"=>new Expression3(-0.7f,-0.5f,0),"b"=>new Expression3(0.7f,-0.5f,0),
                "c"=>new Expression3(method=="udQuad"?0.7f:0,0.6f,0),_=>new Expression3(-0.7f,0.6f,0)};
            if(name=="a") return new Expression3(-0.4f,-0.6f,-0.2f);
            if(name=="b"&&(method.Contains("Cylinder")||method.Contains("Cone")||method=="sdCapsule"||method=="sdVesicaSegment")) return new Expression3(0.5f,0.7f,0.2f);
            return new Expression3(1,0.7f,0.9f);
        }
        if(type==typeof(Func<Expression2,Expression>)) return (Func<Expression2,Expression>)(q=>IqSdf.sdCircle(q,0.5f));
        if(type==typeof(Func<Expression3,Expression>)) return parameter.Name=="displacement" ?
            (Func<Expression3,Expression>)(q=>0.1f*q.x.Sin()*q.y.Sin()) : q=>IqSdf.sdSphere(q-new Expression3(0.1f,0,0),0.5f);
        throw new Exception("No IQ argument for " + parameter);
    }
    static unsafe void NativeIqMesh(ShapeBuilder s,Expression expression,string name)
    {
        using var shape=s.Compile(expression);
        var mesher=shape.CreateMesher();IntPtr mesh=IntPtr.Zero;
        try
        {
            var bounds=new Native.Bounds { Min=new Vector3(-1.5f,-1.5f,-1.5f),Max=new Vector3(1.5f,1.5f,1.5f) };
            fixed (float* parameters = shape.Defaults)
                Native.Check(Native.fidget_mesher_generate(mesher,parameters,(uint)shape.Defaults.Length,in bounds,5,out mesh),"IQ "+name);
            Native.Check(Native.fidget_mesh_prepare_surface_normals(mesher,mesh),"IQ normals "+name);
            Native.Check(Native.fidget_mesh_get_counts(mesh,out var counts),"IQ counts "+name);
            if(counts.Vertices==0||counts.Indices==0) throw new Exception("Empty IQ mesh: "+name);
        }
        finally { Native.fidget_mesh_free(mesh);Native.fidget_mesher_free(mesher); }
    }
}
