---
title: "Hàng đợi, định hướng và Dừng"
description: "Đưa vào hàng đợi và sắp xếp lại các tin nhắn tiếp theo, định hướng tác nhân được hỗ trợ, tạm dừng việc gửi và hiểu các lần ngắt hoặc kết quả lượt không chắc chắn."
---

Đưa vào hàng đợi, định hướng và dừng giải quyết những vấn đề khác nhau. Hãy chọn điều khiển theo việc chỉ dẫn cần tác động lên lượt tiếp theo hay lượt đang chạy dở.

## Đưa lượt tiếp theo vào hàng đợi {#queue-a-follow-up}

Gửi thêm chỉ dẫn trong khi tác nhân đang bận để giữ nó cho lượt sau. Hàng đợi hiện các mục đang chờ cùng các điều khiển để sửa, xóa và sắp xếp lại chúng. Hãy giữ đúng thứ tự phụ thuộc: chỉ dẫn chạy kiểm thử nên đứng sau thay đổi mà nó kiểm thử.

Nếu một lượt bắt đầu ở tab trình duyệt khác ngay lúc bạn gửi tin nhắn, Garcon xếp tin nhắn cùng tệp đính kèm vào hàng đợi. Nếu Garcon yêu cầu chọn lại chế độ quyền, hãy chọn chế độ trước khi gửi lại. Nếu hàng đợi cũng từ chối tin nhắn, Garcon khôi phục bản nháp trừ khi bạn đã chỉnh sửa nó rồi. Nếu bạn gửi lệnh có dấu gạch chéo, chuyển tác nhân, ghi đè mô hình hoặc gửi khi cài đặt đang được lưu, một phản hồi bận sẽ khôi phục bản nháp thay vào đó.

Hãy tạm dừng hàng đợi khi bạn muốn kiểm tra kết quả hiện tại trước khi bất kỳ lượt tiếp theo nào bắt đầu. Tiếp tục cho phép công việc đang chờ chạy tiếp; nó không phải yêu cầu chạy lại lượt đã hoàn tất.

Điều khiển hàng đợi hiển thị lý do việc gửi bị tạm dừng, gồm tạm dừng thủ công, lượt thất bại và trạng thái hoàn tất không chắc chắn. Hãy xử lý điều kiện được nêu thay vì nhấn Gửi lặp đi lặp lại. Một mục có kết quả không chắc chắn có thể đã đến được trình thực thi rồi.

## Định hướng công việc đang chạy {#steer-active-work}

Khi được hỗ trợ, hãy dùng nút định hướng hoặc `/steer <guidance>` (`/st` là tên viết tắt) để dẫn dắt lượt đang chạy. Ví dụ:

```text
/steer Keep the patch limited to the parser. Do not update generated bindings.
```

Định hướng phụ thuộc vào khả năng của tích hợp và không tương đương với prompt bền vững cho lượt tiếp theo. Nếu tích hợp không định hướng được, hãy dùng hàng đợi hoặc dừng lại rồi gửi chỉ dẫn mới. Tệp đính kèm và các tính năng nhập liệu khác có thể không được đường truyền định hướng chấp nhận.

## Ngắt hoặc dừng {#interrupt-or-stop}

Dùng thao tác ngắt và gửi khi bạn thật sự muốn thay tác vụ đang chạy bằng chỉ dẫn đang xếp hàng. Dùng Dừng để yêu cầu công việc đang chạy dừng lại. Hãy kiểm tra trạng thái hàng đợi còn lại sau đó; dừng không có nghĩa là mọi chỉ dẫn đang chờ đã bị xóa.

Không thao tác nào hoàn tác các chỉnh sửa tệp, commit Git, lệnh gọi mạng hay các tác động phụ khác đã thực hiện. Hãy kiểm tra trạng thái kho thực tế trước khi bắt đầu lại công việc.

## Ngắt kết nối và khởi động lại {#disconnects-and-restarts}

Khởi động lại bộ điều khiển xóa các mục trong hàng đợi và phê duyệt đang chờ. Hãy kiểm tra bản ghi hội thoại và trình thực thi trước khi gửi lại công việc. Dùng [prompt theo lịch](/vi/schedules/) cho cấu hình tương lai lưu lâu dài, đồng thời nhớ rằng các lần chạy bị lỡ hoặc không chắc chắn không được tự động phát lại mù quáng.

Khi trình thực thi từ xa ngắt kết nối, công việc của nó không chuyển sang Local. Hãy kiểm tra máy tính và bản ghi hội thoại sau khi kết nối lại. Kết quả không rõ là lý do để điều tra, không phải sự cho phép tự động để chạy lại lệnh.
