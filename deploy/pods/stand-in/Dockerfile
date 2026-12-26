FROM python:3.13-alpine
COPY stand_in.py /stand_in.py
USER 65532
EXPOSE 9000
ENTRYPOINT ["python", "-u", "/stand_in.py"]
CMD ["serve"]
