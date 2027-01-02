v {xschem version=3.4.7 file_version=1.2}
G {}
K {}
V {}
S {}
E {}
T {Text with a brace \} and
C \{not an instance\} 0 0 0 0} -200 -300 0 0 0.4 0.4 {}
N 220 -200 220 -100 {lab=out}
N 180 -170 100 -170 {lab=in}
C {sky130_fd_pr/nfet_01v8.sym} 200 -170 0 0 {name=M1
W=1
L=0.15
nf=1
mult=1
ad="expr('int((@nf + 1)/2) * @W / @nf * 0.29')"
model=nfet_01v8
spiceprefix=X
}
C {sky130_fd_pr/pfet_01v8.sym} 400 -170 0 1 {name=M2 W=2 L=0.15 nf=1 mult=1 model=pfet_01v8 spiceprefix=X}
C {sky130_fd_pr/nfet_01v8.sym} 600 -170 1 0 {name=M3[3:0] W=1 L=0.15 nf=1 mult=1 model=nfet_01v8 spiceprefix=X}
C {devices/res.sym} 700 -300 1 1 {name=R1 value="1 k" m=1}
C {devices/capa.sym} 800 -170 3 1 {name=C1 m=1 value=1p}
C {devices/vsource.sym} 900 -170 2 0 {name=V1 value=1.8}
C {devices/ipin.sym} 100 -170 0 0 {name=p1 lab=in}
C {devices/opin.sym} 220 -100 1 0 {name=p2 lab=out}
C {devices/iopin.sym} 220 -260 3 0 {name=p3 lab=VDD}
C {devices/lab_pin.sym} 380 -260 2 0 {name=p4 sig_type=std_logic lab=D[3:0]}
C {devices/lab_wire.sym} 500 -60 0 0 {name=p5 lab=xbias.fb}
C {devices/gnd.sym} 900 -60 0 0 {name=l1 lab=GND}
C {devices/noconn.sym} 700 -60 0 0 {name=l2}
C {devices/code_shown.sym} 0 -500 0 0 {name=s1 only_toplevel=false value=".op"}
C {devices/launcher.sym} 500 -500 0 0 {name=h1 descr="a launcher" tclcommand="puts a"}
C {devices/title.sym} 160 0 0 0 {name=l3 author="OpenHIGHWAY"}
C {devices/res.sym} 1000 -300 0 0 {name=R2 value=1k spice_ignore=true}
