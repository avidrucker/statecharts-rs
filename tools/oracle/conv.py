import json,sys,xml.etree.ElementTree as ET
cases=json.load(open(sys.argv[1])); lim=int(sys.argv[3])
def t(e): return [e.tag.split('}')[-1],dict(e.attrib),[t(c) for c in e]]
json.dump([{"tree":t(ET.fromstring(c["xml"])),"events":c["events"],"steps":c["steps"]} for c in cases[:lim]],open(sys.argv[2],"w"))
